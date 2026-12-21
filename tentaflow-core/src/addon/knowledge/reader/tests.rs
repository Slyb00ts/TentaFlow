// ============ File: tests.rs - Compare a signed mixed-ACL graph with physically isolated sources ============

use super::*;
use crate::addon::knowledge::graph::Graph;
use crate::mesh::security::MeshSecurity;
use crate::services::org::DEFAULT_ORG_ID;
use crate::services::tentagraf::{
    self,
    retrieve::{
        self, FilterModel, FilterPrompt, GraphIndex, Question, Retrieval, RetrieveSettings,
    },
    tests::{axis, document, fragment, TestEmbedder},
    BuildSettings, ChatReply, ChatTurn, DocumentInput,
};
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use std::sync::Arc;
use tentaflow_sdk_spec::protocol::knowledge::{
    KnowledgeDocument, KnowledgeEvidence, KnowledgeFetchOutput, KnowledgeGrantInput,
    KnowledgeViewInput, KnowledgeViewKind,
};

const ADDON: &str = "notes-00000501";
const SOURCE: &str = "notes";
const WRITER: &str = "author";

struct Sample {
    doc: KnowledgeDocument,
    graph: DocumentInput,
    extraction: Extraction,
}

enum Extraction {
    Ready,
    Pending,
    Superseded,
}

fn sample(
    signer: &GrantScope<'_>,
    id: &str,
    passage: u64,
    reader: Option<&str>,
    triples: &[[&str; 3]],
) -> Result<Sample> {
    let grant = KnowledgeGrantInput {
        source: SOURCE.into(),
        doc_id: id.into(),
        subject_kind: if reader.is_some() { 1 } else { 3 },
        subject_id: reader.unwrap_or_default().into(),
        stamp_ms: 700,
        collection: false,
    };
    let evidence = KnowledgeEvidence {
        subject_kind: grant.subject_kind,
        subject_id: grant.subject_id.clone(),
        stamp_ms: grant.stamp_ms,
        collection_id: None,
        grant: minicbor::to_vec(signer.sign(&grant)?)?,
    };
    let text = triples
        .iter()
        .map(|t| t.join(" "))
        .collect::<Vec<_>>()
        .join(". ");
    let entities: Vec<_> = triples.iter().flat_map(|t| [t[0], t[2]]).collect();
    let graph = document(id, vec![fragment(passage, 0, &text, &entities, triples)]);
    Ok(Sample {
        doc: KnowledgeDocument {
            doc_id: id.into(),
            title: id.into(),
            owner: signer.owner.into(),
            body: text,
            grants: vec![evidence],
            metadata: KnowledgeMetadata {
                version: 1,
                tags: vec![id.into()],
                ..Default::default()
            },
        },
        graph,
        extraction: Extraction::Ready,
    })
}

async fn publish(
    dir: &Path,
    owner: Option<&str>,
    signer: Option<&GrantScope<'_>>,
    rows: &[&Sample],
    embedder: &TestEmbedder,
) -> Result<()> {
    std::fs::create_dir(dir)?;
    let mut store = AddonSource::open(
        Connection::open(dir.join("knowledge.db"))?,
        DEFAULT_ORG_ID,
        ADDON,
        SOURCE,
        owner,
    )?;
    let db = addon_index::open_pool(dir)?;
    let gate = tentagraf::write_gate(dir.to_str().unwrap()).await;
    for row in rows {
        let doc = &row.doc;
        store.apply_changes(signer, &[doc.doc_id.clone()].into(), |_| {
            Ok(KnowledgeFetchOutput {
                documents: vec![doc.clone()],
                withdrawals: vec![],
            })
        })?;
        if !matches!(row.extraction, Extraction::Pending) {
            tentagraf::build_document(
                &db,
                &gate,
                row.graph.clone(),
                embedder,
                &BuildSettings::default(),
            )
            .await?;
        }
        let extracted = matches!(row.extraction, Extraction::Ready);
        store.conn.execute(
            "INSERT INTO kn_ready(id,digest,class,model,chunks,graph)
             SELECT d.id,v.digest,a.class,?2,1,?3 FROM kn_text_documents d
             JOIN kn_text_revisions v USING(id) JOIN kn_access a USING(id) WHERE d.doc_id=?1",
            params![doc.doc_id, row.graph.embedding.target_model, extracted],
        )?;
    }
    Ok(())
}

fn read(
    personal: &Path,
    shared: &Path,
    request: NoteRead<'_>,
    rows: &[&Sample],
    revoke: Option<&str>,
) -> Result<ReadSet> {
    ReadSet::read(
        request,
        HashMap::new(),
        false,
        |scope| {
            let dir = if scope.owner.is_some() {
                personal.to_owned()
            } else {
                shared.join("shared")
            };
            Ok(Connection::open_with_flags(
                dir.join("knowledge.db"),
                OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?)
        },
        |input| {
            input
                .doc_ids
                .iter()
                .map(|id| {
                    let doc = &rows.iter().find(|row| row.doc.doc_id == *id).unwrap().doc;
                    Ok(KnowledgeCheck {
                        doc_id: doc.doc_id.clone(),
                        owner: doc.owner.clone(),
                        version: doc.metadata.version,
                        // Simulate the canonical guest state immediately after
                        // withdrawal but before the background index catches up.
                        grants: if id == "withdrawn" || revoke == Some(id.as_str()) {
                            vec![]
                        } else {
                            doc.grants.clone()
                        },
                        project: None,
                    })
                })
                .collect()
        },
    )
}

#[derive(Default)]
struct KeepAll(parking_lot::Mutex<String>);

#[async_trait::async_trait]
impl FilterModel for KeepAll {
    async fn complete(&self, turns: &[ChatTurn]) -> Result<ChatReply> {
        let input = &turns.last().unwrap().content;
        *self.0.lock() = input.clone();
        Ok(ChatReply {
            text: input.lines().last().unwrap().into(),
            truncated: false,
        })
    }
}

async fn rank(set: &ReadSet, viewer: &Viewer) -> Result<(String, Retrieval)> {
    let probe = axis(0);
    let sources: Vec<_> = set
        .stores
        .iter()
        .filter(|s| s.dimension == Some(probe.len()))
        .map(|s| (s.key.as_str(), &s.conn))
        .collect();
    let graph = GraphIndex::compose(
        &sources,
        probe.len(),
        &set.graph_links(),
        &viewer.key(),
        &set.revision,
    )?;
    let model = KeepAll::default();
    let question = Question {
        text: "atlas",
        vector: &probe,
        embedding_model: "bge-m3",
    };
    let settings = RetrieveSettings {
        candidates: 64,
        ..Default::default()
    };
    let ranking = retrieve::rank_index(
        graph.clone(),
        question,
        retrieve::FactSelection::Prompt(&FilterPrompt::factory(), &model),
        &settings,
    )
    .await?;
    assert_eq!(
        retrieve::rank_index(
            graph,
            question,
            retrieve::FactSelection::Similarity,
            &settings
        )
        .await?,
        ranking,
        "an unfiltered search must rank the same visible facts as a filter keeping every candidate"
    );
    Ok((model.0.into_inner(), ranking))
}

#[tokio::test]
async fn scoped_graph_matches_a_database_containing_only_the_readers_documents() -> Result<()> {
    let core = crate::db::init(Path::new(":memory:"))?;
    let create = |name: &str| {
        repository::create_user_account_with_rights(
            &core,
            &repository::NewUserAccount {
                username: name,
                password_hash: "hash",
                display_name: name,
                email: &format!("{name}@example.org"),
                role: "user",
            },
            &[],
        )
    };
    let alice = create("graph-alice")?;
    let bob = create("graph-bob")?;
    let identity = MeshSecurity::new(
        core.clone(),
        Arc::new(crate::crypto::SettingsCipher::new(&[5; 32])),
    )?;
    let signer = GrantScope {
        org: DEFAULT_ORG_ID,
        addon: ADDON,
        owner: WRITER,
        identity: &identity,
    };
    // A withdrawn passage introduced both the first display spelling and
    // a link between endpoints that remain individually visible.
    let withdrawn = sample(
        &signer,
        "withdrawn",
        1,
        Some(&alice),
        &[
            ["ATLAS!", "conceals", "quartz"],
            ["ATLAS!", "supports", "cedar"],
        ],
    )?;
    let base = sample(
        &signer,
        "base",
        2,
        None,
        &[["Atlas", "supports", "cedar"], ["cedar", "meets", "quartz"]],
    )?;
    let a = sample(
        &signer,
        "orbital",
        3,
        Some(&alice),
        &[
            ["atlas", "supports", "cedar"],
            ["atlas", "guards", "orbital"],
        ],
    )?;
    let b = sample(
        &signer,
        "solstice",
        4,
        Some(&bob),
        &[
            ["atlas", "supports", "cedar"],
            ["atlas", "guides", "solstice"],
        ],
    )?;
    let mut pending = sample(
        &signer,
        "unprocessed",
        5,
        Some("other"),
        &[["atlas", "hides", "unfinished"]],
    )?;
    pending.extraction = Extraction::Pending;
    // A completed dense index can coexist with a superseded extraction.
    let mut dense = sample(&signer, "dense", 6, None, &[["atlas", "hid", "obsolete"]])?;
    dense.extraction = Extraction::Superseded;
    let embedder = TestEmbedder::with(&[
        ("atlas supports cedar", axis(0)),
        ("atlas conceals quartz", axis(0)),
        ("quartz", axis(1)),
        ("orbital", axis(1)),
        ("solstice", axis(1)),
    ]);
    let mixed = [&withdrawn, &base, &a, &b, &pending, &dense];
    let full = tempfile::tempdir()?;
    publish(
        &full.path().join("shared"),
        None,
        Some(&signer),
        &mixed,
        &embedder,
    )
    .await?;
    let request = KnowledgeViewInput {
        source: SOURCE.into(),
        kind: KnowledgeViewKind::Graph,
        query: String::new(),
        center: None,
        depth: 0,
        limit: 50_000,
        federate: false,
        filter: KnowledgeFilter::default(),
    };

    for (user, own, other) in [(&alice, &a, &b), (&bob, &b, &a)] {
        let viewer = Viewer {
            peer: None,
            org: DEFAULT_ORG_ID.into(),
            addon: ADDON.into(),
            source: SOURCE.into(),
            user: user.clone(),
        };
        let grants = Grants {
            principals: AddonSource::personal_principals(&core, DEFAULT_ORG_ID, user)?,
            projects: BTreeMap::new(),
            link_origin: None,
            role: "user".into(),
            embeddings: Some(base.graph.embedding.target_model.clone()),
            generation: Some("generation".into()),
        };
        // Both stores contain passage 2. Cross-store links must use scoped
        // identities and an inaccessible link must not create a ghost node.
        let mut private = sample(&signer, "personal", 2, None, &[["local", "owns", "field"]])?;
        private.doc.owner = user.clone();
        private.doc.grants.clear();
        private.doc.metadata.links = vec!["base".into(), "orbital".into(), "solstice".into()];
        let isolated = tempfile::tempdir()?;
        let visible = [&base, own, &dense];
        publish(
            &isolated.path().join("shared"),
            None,
            Some(&signer),
            &visible,
            &embedder,
        )
        .await?;
        let personal = isolated.path().join("personal");
        publish(&personal, Some(user), None, &[&private], &embedder).await?;
        let selected = |shared: &Path,
                        filter: &KnowledgeFilter,
                        revoke: Option<&str>,
                        selection: &[String]| {
            read(
                &personal,
                shared,
                NoteRead {
                    viewer: &viewer,
                    grants: &grants,
                    identity: Some(&identity),
                    filter,
                    literal: None,
                    selection,
                },
                &[&withdrawn, &base, &a, &b, &pending, &dense, &private],
                revoke,
            )
        };
        let load = |shared: &Path, filter: &KnowledgeFilter, revoke: Option<&str>| {
            selected(shared, filter, revoke, &[])
        };
        let narrow = selected(
            full.path(),
            &request.filter,
            None,
            &[own.doc.doc_id.clone(), other.doc.doc_id.clone()],
        )?;
        assert_eq!(
            narrow.documents.keys().collect::<Vec<_>>(),
            vec![&own.doc.doc_id]
        );
        let (facts, _) = rank(&narrow, &viewer).await?;
        assert!(facts.contains(&own.doc.title));
        assert!(!facts.contains(&other.doc.title));
        assert!(!facts.contains("local"));
        let actual = load(full.path(), &request.filter, None)?;
        let expected = load(isolated.path(), &request.filter, None)?;
        assert!(!actual.pending);
        assert!(actual.documents["dense"].ready);
        assert_eq!(actual.documents.len(), 4);
        assert_eq!(actual.links().len(), 2);
        assert_eq!(actual.stores[1].restricted, user == &alice);
        assert!(!expected.stores[1].restricted);
        let filtered = load(
            full.path(),
            &KnowledgeFilter {
                tags: vec!["dense".into()],
                ..Default::default()
            },
            None,
        )?;
        assert!(filtered.stores[1].restricted);
        assert_eq!(filtered.documents.len(), 1);
        assert!(filtered.documents["dense"].ready);
        assert!(filtered.stores[1].dimension.is_none());
        assert!(tentagraf::passage_rows(&filtered.stores[1].conn)?.is_empty());
        for (lhs, rhs) in actual.stores.iter().zip(&expected.stores) {
            assert_eq!(
                tentagraf::passage_rows(&lhs.conn)?,
                tentagraf::passage_rows(&rhs.conn)?
            );
            assert_eq!(
                tentagraf::passage_entity_links(&lhs.conn)?,
                tentagraf::passage_entity_links(&rhs.conn)?
            );
            assert_eq!(
                tentagraf::fact_rows(&lhs.conn)?,
                tentagraf::fact_rows(&rhs.conn)?
            );
            assert_eq!(
                tentagraf::entity_pair_weights(&lhs.conn)?,
                tentagraf::entity_pair_weights(&rhs.conn)?
            );
        }
        let shared = &actual.stores[1].conn;
        assert!(tentagraf::any_file_without_graph(shared)?);
        assert!(actual.stores[1].dimension.is_some());
        assert_eq!(tentagraf::passage_rows(shared)?.len(), 2);
        let pairs = tentagraf::entity_pair_weights(shared)?;
        assert!(pairs.iter().any(|pair| pair.synonym.is_some()));
        assert!(pairs.iter().any(|pair| pair.fact_count == 2));
        let mut graph = Graph::default();
        let pages = graph.update(&actual, &viewer, &grants, &request)?;
        assert_eq!(
            pages,
            Graph::default().update(&expected, &viewer, &grants, &request)?
        );
        assert!(pages
            .iter()
            .flat_map(|p| &p.labels)
            .all(|n| n.label != "ATLAS!" && n.label != "obsolete"));
        assert!(pages
            .iter()
            .flat_map(|p| &p.labels)
            .any(|n| n.label == "Atlas"));
        let answer = rank(&actual, &viewer).await?;
        assert_eq!(answer, rank(&expected, &viewer).await?);
        let (input, Retrieval::Ranked(ranking)) = answer else {
            panic!("missing scoped graph ranking")
        };
        assert!(input.contains(&own.doc.title));
        assert!(!input.contains(&other.doc.title));
        assert!(
            !input.contains("conceals") && !input.contains("ATLAS!") && !input.contains("obsolete")
        );
        assert_eq!(ranking.kept_facts, 4);
        assert_eq!(ranking.passages.len(), 3);

        // A body-only edit within one UTC day must not read the TentaGraf
        // tables again. Crossing midnight updates just the timeline label.
        let mut edited = load(full.path(), &request.filter, None)?;
        for store in &edited.stores {
            store
                .conn
                .authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
                    AuthAction::Read { table_name, .. } if table_name.starts_with("tg_") => {
                        Authorization::Deny
                    }
                    _ => Authorization::Allow,
                }))?;
        }
        let doc = edited.documents.get_mut("dense").unwrap();
        doc.metadata.version += 1;
        doc.metadata.updated_ms = 9_000;
        doc.metadata.has_image = true;
        assert!(graph
            .update(&edited, &viewer, &grants, &request)?
            .is_empty());
        edited
            .documents
            .get_mut("dense")
            .unwrap()
            .metadata
            .updated_ms = 86_401_000;
        let day = graph.update(&edited, &viewer, &grants, &request)?;
        assert_eq!(day.len(), 1);
        assert_eq!(day[0].nodes.len(), 1);
        assert_eq!(day[0].labels[0].doc_id.as_deref(), Some("dense"));
        assert_eq!(day[0].labels[0].date, Some(86_400_000));
        assert!(
            day[0].edges.is_empty()
                && day[0].remove_nodes.is_empty()
                && day[0].remove_edges.is_empty()
        );

        // A live view must retire the note, tag and entity as well as every
        // incident edge, even if the source has yet to process the withdrawal.
        let revoked = load(full.path(), &request.filter, Some(&own.doc.doc_id))?;
        let patch = graph.update(&revoked, &viewer, &grants, &request)?;
        let removed: BTreeSet<_> = pages
            .iter()
            .flat_map(|p| p.nodes.iter().zip(&p.labels))
            .filter_map(|(&id, label)| (label.label == own.doc.title).then_some(id))
            .collect();
        assert_eq!(removed.len(), 3);
        assert_eq!(
            removed,
            patch
                .iter()
                .flat_map(|p| p.remove_nodes.iter().copied())
                .collect::<BTreeSet<_>>()
        );
        let edges: BTreeSet<_> = pages
            .iter()
            .flat_map(|p| p.edges.iter().zip(p.sources.iter().zip(&p.targets)))
            .filter_map(|(&edge, (a, b))| {
                (removed.contains(a) || removed.contains(b)).then_some(edge)
            })
            .collect();
        assert!(!edges.is_empty());
        assert_eq!(
            edges,
            patch
                .iter()
                .flat_map(|p| p.remove_edges.iter().copied())
                .collect::<BTreeSet<_>>()
        );
        assert!(patch
            .iter()
            .flat_map(|p| &p.labels)
            .all(|label| label.label != own.doc.title));
        assert!(graph
            .update(&revoked, &viewer, &grants, &request)?
            .is_empty());
        let (prompt, _) = rank(&revoked, &viewer).await?;
        assert!(!prompt.contains(&own.doc.title));
        assert!(prompt.contains("local"));

        // A model change does not bump the document version. Reusing the
        // combined index here would still pass the private facts to the filter.
        let changed = Connection::open(personal.join("knowledge.db"))?.execute(
            "UPDATE tg_meta SET value='other-space' WHERE key='embedding_target_model'",
            [],
        )?;
        assert_eq!(changed, 1);
        let incompatible = load(full.path(), &request.filter, Some(&own.doc.doc_id))?;
        assert_eq!(incompatible.stores[0].dimension, None);
        assert!(incompatible.stores[1].dimension.is_some());
        assert_ne!(incompatible.revision, revoked.revision);
        let (prompt, _) = rank(&incompatible, &viewer).await?;
        assert!(!prompt.contains("local"));
    }
    Ok(())
}
