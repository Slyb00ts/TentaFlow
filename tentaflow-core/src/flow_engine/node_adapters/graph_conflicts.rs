// =============================================================================
// File: flow_engine/node_adapters/graph_conflicts.rs
// Purpose: GraphConflictsNodeAdapter (NODE_TYPE="graph_conflicts") - the memory
//          curation step of a knowledge-graph ingest. Facts of one source that
//          point at different targets are the only place two facts can
//          contradict each other; a group is those with one relation name, or
//          (`group_by = "target_type"`, the default) those whose targets are of
//          one type, which also catches one claim worded as two relations. For each such group a detection
//          agent decides whether the facts can all hold; for those that cannot,
//          a resolution agent reads the fragments each fact came from and keeps,
//          rewrites or discards every one of them.
//
//          The block runs after `graph_extract` and shares its three gates
//          (graph home, `graph_enabled`, the `graph` feature). It is registered
//          unconditionally for the same reason: a seeded flow naming it must
//          validate on a build without a graph backend.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::envelope::{FlowEnvelope, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "graph_conflicts";

pub struct GraphConflictsNodeAdapter;

impl GraphConflictsNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for GraphConflictsNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for GraphConflictsNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Json)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("full", FlowDataType::Json)]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("graph_conflicts adapter: missing input edge"))?;
        let out: FlowEnvelope = (*input.envelope).clone();

        #[cfg(not(feature = "graph"))]
        {
            let _ = (node, ctx);
            Ok(out)
        }

        #[cfg(feature = "graph")]
        {
            use crate::flow_engine::node_adapters::graph_extract::GraphExtractNodeAdapter;
            if !GraphExtractNodeAdapter::graph_enabled(node, &input.envelope)
                || ctx.graph_home.is_none()
            {
                return Ok(out);
            }
            adjudication::run(node, &input.envelope, ctx, out).await
        }
    }
}

#[cfg(feature = "graph")]
mod adjudication {
    use super::*;
    use crate::flow_engine::node_adapters::graph_extract::extraction::{
        addon_scope, ask, org_scope, passage_prefix, pick_collection, relation_key, resolve_step,
        truncate_chars, Step,
    };
    use crate::flow_engine::node_adapters::rag_multihop::extract_json_object;
    use crate::flow_engine::node_adapters::{block_agent_at, setting_usize, BlockAgent};
    use crate::services::graph::provenance::doc_ids_of;
    use crate::services::graph::{StatedFact, JUDGED_PROPS};
    use serde_json::{json, Value};
    use std::collections::{BTreeMap, BTreeSet, HashSet};

    const DEFAULT_MIN_CONFIDENCE: f64 = 0.85;
    const DEFAULT_MAX_GROUP_FACTS: usize = 20;
    const DEFAULT_MAX_GROUPS: usize = 64;
    const DEFAULT_EVIDENCE_PER_FACT: usize = 2;
    const DEFAULT_EVIDENCE_CHARS: usize = 1200;
    /// How many fragments naming one entity are looked through for evidence.
    const MENTION_SCAN: u32 = 64;
    const MAX_RELATION_CHARS: usize = 120;
    /// Conflict kinds a resolution is asked for. Anything else the detection
    /// agent answers (duplicate, none, uncertain) leaves the facts as they are.
    const HARD_KINDS: [&str; 3] = ["mutual", "temporal", "granularity"];

    pub(super) struct Limits {
        /// Whether a group is the facts of one source with one relation name,
        /// or all its facts whose targets are of one type.
        pub by_target_type: bool,
        /// Whether facts stated by a single document are checked against each
        /// other, or only facts that different documents stated.
        pub within_document: bool,
        pub min_confidence: f64,
        pub max_group_facts: usize,
        pub max_groups: usize,
        pub evidence_per_fact: usize,
        pub evidence_chars: usize,
    }

    fn limits(node: &FlowNode) -> Limits {
        Limits {
            by_target_type: node.config.get("group_by").and_then(|v| v.as_str())
                != Some("relation"),
            within_document: node
                .config
                .get("within_document")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            min_confidence: node
                .config
                .get("min_confidence")
                .and_then(|v| v.as_f64())
                .map(|v| v.clamp(0.0, 1.0))
                .unwrap_or(DEFAULT_MIN_CONFIDENCE),
            max_group_facts: setting_usize(node, "max_group_facts", DEFAULT_MAX_GROUP_FACTS, 2, 100),
            max_groups: setting_usize(node, "max_groups", DEFAULT_MAX_GROUPS, 1, 10_000),
            evidence_per_fact: setting_usize(
                node,
                "evidence_per_fact",
                DEFAULT_EVIDENCE_PER_FACT,
                1,
                10,
            ),
            evidence_chars: setting_usize(node, "evidence_chars", DEFAULT_EVIDENCE_CHARS, 100, 8000),
        }
    }

    /// The agent's own prompt is the whole instruction: the block has no prompt
    /// of its own to fall back to, so an agent without one cannot be used.
    fn step(node: &FlowNode, envelope: &FlowEnvelope, agent: &BlockAgent) -> Result<Step> {
        let step = resolve_step(node, envelope, Some(agent), "");
        if step.system_prompt.trim().is_empty() {
            return Err(anyhow!(
                "graph_conflicts adapter: the chosen agent has no system prompt"
            ));
        }
        Ok(step)
    }

    pub(super) async fn run(
        node: &FlowNode,
        envelope: &FlowEnvelope,
        ctx: &ExecutionContext,
        out: FlowEnvelope,
    ) -> Result<FlowEnvelope> {
        let Some(detector) = block_agent_at(node, "detect_agent_id")? else {
            return Ok(out);
        };
        let detect = step(node, envelope, &detector)?;
        let resolve = block_agent_at(node, "resolve_agent_id")?
            .map(|agent| step(node, envelope, &agent))
            .transpose()?;
        adjudicate(node, envelope, ctx, &detect, resolve.as_ref(), out).await
    }

    pub(super) async fn adjudicate(
        node: &FlowNode,
        envelope: &FlowEnvelope,
        ctx: &ExecutionContext,
        detect: &Step,
        resolve: Option<&Step>,
        mut out: FlowEnvelope,
    ) -> Result<FlowEnvelope> {
        let org = org_scope(ctx);
        let addon = addon_scope(ctx)?;
        let collection = pick_collection(node);
        let limits = limits(node);

        let facts = ctx
            .graph
            .contested_facts(&org, addon, &collection, limits.by_target_type)
            .map_err(|e| anyhow!("graph_conflicts adapter: reading facts: {e}"))?;
        let groups = open_groups(facts, &limits);

        let (mut checked, mut conflicts, mut unreadable, mut unresolved) = (0usize, 0, 0, 0);
        let (mut discarded, mut modified) = (0usize, 0usize);
        for group in groups.iter().take(limits.max_groups) {
            checked += 1;
            let raw = ask(
                node,
                envelope,
                ctx,
                detect,
                "detect",
                json!({ "facts": listing(group, None) }).to_string(),
            )
            .await?;
            let Some(findings) = parse_detection(&raw, group.len(), limits.min_confidence) else {
                unreadable += 1;
                continue;
            };
            let mut gone: HashSet<usize> = HashSet::new();
            if !findings.facts.is_empty() {
                conflicts += 1;
                let Some(resolve) = resolve else {
                    continue;
                };
                let evidence: BTreeMap<usize, Vec<String>> = findings
                    .facts
                    .iter()
                    .map(|i| {
                        (
                            *i,
                            evidence(ctx, &org, addon, &collection, &group[*i], &limits),
                        )
                    })
                    .collect();
                let user = json!({
                    "conflict_types": findings.kinds,
                    "facts": listing(group, Some((&findings.facts, &evidence))),
                })
                .to_string();
                let raw = ask(node, envelope, ctx, resolve, "resolve", user).await?;
                let Some(rulings) = parse_resolution(&raw, &findings.facts) else {
                    unresolved += 1;
                    continue;
                };
                for (index, ruling) in rulings {
                    let fact = &group[index];
                    let renamed = match &ruling {
                        Ruling::Modified(relation) => Some(truncate_chars(
                            &relation_key(relation),
                            MAX_RELATION_CHARS,
                        ))
                        .filter(|key| !key.is_empty() && *key != fact.rel),
                        _ => None,
                    };
                    if let Some(relation) = &renamed {
                        ctx.graph
                            .upsert_edge_with_quota(
                                &org,
                                addon,
                                &collection,
                                &fact.src,
                                relation,
                                &fact.dst,
                                1.0,
                                JUDGED_PROPS,
                                &fact.provenance,
                            )
                            .map_err(|e| anyhow!("graph_conflicts adapter: fact rewrite: {e}"))?;
                        modified += 1;
                    }
                    if renamed.is_some() || ruling == Ruling::Discarded {
                        ctx.graph
                            .delete_edge_in(&org, addon, &collection, &fact.src, &fact.rel, &fact.dst)
                            .map_err(|e| anyhow!("graph_conflicts adapter: fact removal: {e}"))?;
                        gone.insert(index);
                        if renamed.is_none() {
                            discarded += 1;
                        }
                    }
                }
            }
            // What is left of the group has been ruled on: it is not sent to a
            // model again until a new fact joins it.
            for (index, fact) in group.iter().enumerate() {
                if gone.contains(&index) || fact.props == JUDGED_PROPS {
                    continue;
                }
                ctx.graph
                    .set_fact_props(&org, addon, &collection, &fact.src, &fact.rel, &fact.dst, JUDGED_PROPS)
                    .map_err(|e| anyhow!("graph_conflicts adapter: marking a fact: {e}"))?;
            }
        }

        // Counts only: fact contents are document content.
        tracing::info!(
            node = %node.id,
            model = %detect.model,
            groups = groups.len(),
            checked,
            conflicts,
            discarded,
            modified,
            unresolved,
            unreadable,
            "graph conflicts adjudicated"
        );
        for (key, value) in [
            ("graph_conflict_groups", checked),
            ("graph_conflicts", conflicts),
            ("graph_conflict_discarded", discarded),
            ("graph_conflict_modified", modified),
            ("graph_conflict_unresolved", unresolved + unreadable),
        ] {
            out.meta.insert(key.into(), json!(value));
        }
        Ok(out)
    }

    /// Groups of facts of one source that still hold a fact nobody ruled on. The unjudged facts come first, so a group cut to the
    /// size limit keeps the ones that brought it here.
    pub(super) fn open_groups(facts: Vec<StatedFact>, limits: &Limits) -> Vec<Vec<StatedFact>> {
        let mut groups: Vec<Vec<StatedFact>> = Vec::new();
        for fact in facts {
            match groups.last_mut() {
                Some(group) if group[0].src == fact.src && group[0].group == fact.group => {
                    group.push(fact)
                }
                _ => groups.push(vec![fact]),
            }
        }
        groups.retain(|group| {
            if group.iter().all(|fact| fact.props == JUDGED_PROPS) {
                return false;
            }
            limits.within_document
                || group
                    .iter()
                    .flat_map(|fact| doc_ids_of(&fact.provenance))
                    .collect::<BTreeSet<_>>()
                    .len()
                    > 1
        });
        for group in &mut groups {
            group.sort_by_key(|fact| fact.props == JUDGED_PROPS);
            group.truncate(limits.max_group_facts);
        }
        groups
    }

    /// The facts as the agents see them, numbered from 1. With `only`, just the
    /// contested ones, each with the fragments it came from.
    fn listing(
        group: &[StatedFact],
        only: Option<(&BTreeSet<usize>, &BTreeMap<usize, Vec<String>>)>,
    ) -> Vec<Value> {
        group
            .iter()
            .enumerate()
            .filter(|(index, _)| only.map_or(true, |(facts, _)| facts.contains(index)))
            .map(|(index, fact)| {
                let mut row = json!({
                    "id": index + 1,
                    "source": fact.src_name,
                    "relation": fact.rel.replace('_', " "),
                    "target": fact.dst_name,
                });
                if let Some((_, evidence)) = only {
                    row["evidence"] = json!(evidence.get(&index).cloned().unwrap_or_default());
                }
                row
            })
            .collect()
    }

    /// Fragments the fact came from: those of its own documents that name its
    /// target, the ones naming its source as well first.
    fn evidence(
        ctx: &ExecutionContext,
        org: &str,
        addon: &str,
        collection: &str,
        fact: &StatedFact,
        limits: &Limits,
    ) -> Vec<String> {
        let naming = |entity: &str| {
            ctx.graph
                .mention_passages(org, addon, collection, entity, MENTION_SCAN)
                .unwrap_or_default()
        };
        let prefixes: Vec<String> = doc_ids_of(&fact.provenance)
            .iter()
            .map(|doc| passage_prefix(doc))
            .collect();
        let with_source: HashSet<String> = naming(&fact.src).into_iter().map(|(id, _)| id).collect();
        let mut found: Vec<(String, String)> = naming(&fact.dst)
            .into_iter()
            .filter(|(id, _)| prefixes.iter().any(|prefix| id.starts_with(prefix)))
            .collect();
        found.sort_by_key(|(id, _)| !with_source.contains(id));
        found
            .into_iter()
            .filter_map(|(_, props)| {
                let props: Value = serde_json::from_str(&props).ok()?;
                Some(truncate_chars(
                    props.get("text")?.as_str()?,
                    limits.evidence_chars,
                ))
            })
            .take(limits.evidence_per_fact)
            .collect()
    }

    /// What the detection agent found: the facts (0-based) taking part in a
    /// hard conflict, and the kinds of conflict named.
    #[derive(Debug, PartialEq)]
    pub(super) struct Findings {
        pub facts: BTreeSet<usize>,
        pub kinds: BTreeSet<String>,
    }

    /// Reads the detection answer. Only a conflict the agent calls hard, of a
    /// kind a resolution exists for and with enough confidence, counts; the
    /// agent is told to prefer "no conflict" and the reader keeps that bias.
    /// `None` = the answer could not be read.
    pub(super) fn parse_detection(raw: &str, facts: usize, min_confidence: f64) -> Option<Findings> {
        let answer = extract_json_object(raw)?;
        let listed = answer.get("conflicts")?.as_array()?;
        let mut found = Findings {
            facts: BTreeSet::new(),
            kinds: BTreeSet::new(),
        };
        for conflict in listed {
            let kind = conflict
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .trim()
                .to_lowercase();
            let hard = conflict.get("hard").and_then(|v| v.as_bool()) == Some(true);
            let confidence = conflict
                .get("confidence")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            if !hard || confidence < min_confidence || !HARD_KINDS.contains(&kind.as_str()) {
                continue;
            }
            let members = fact_numbers(conflict.get("facts"), facts);
            if members.len() < 2 {
                continue;
            }
            found.facts.extend(members);
            found.kinds.insert(kind);
        }
        Some(found)
    }

    fn fact_numbers(value: Option<&Value>, facts: usize) -> BTreeSet<usize> {
        value
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_u64())
            .filter(|n| *n >= 1 && *n as usize <= facts)
            .map(|n| n as usize - 1)
            .collect()
    }

    #[derive(Debug, Clone, PartialEq)]
    pub(super) enum Ruling {
        Kept,
        Modified(String),
        Discarded,
    }

    impl Ruling {
        fn rank(&self) -> u8 {
            match self {
                Ruling::Kept => 1,
                Ruling::Modified(_) => 2,
                Ruling::Discarded => 3,
            }
        }
    }

    /// Reads the resolution answer for the contested facts. A fact the agent
    /// did not rule on stays; of several rulings on one fact the strictest
    /// wins. `None` = unreadable, or every contested fact discarded: evidence
    /// that contradicts itself is not a reason to forget all of it.
    pub(super) fn parse_resolution(
        raw: &str,
        contested: &BTreeSet<usize>,
    ) -> Option<BTreeMap<usize, Ruling>> {
        let answer = extract_json_object(raw)?;
        let listed = answer.get("resolved")?.as_array()?;
        let mut rulings: BTreeMap<usize, Ruling> = BTreeMap::new();
        for entry in listed {
            let Some(index) = entry
                .get("id")
                .and_then(|v| v.as_u64())
                .and_then(|n| (n as usize).checked_sub(1))
                .filter(|index| contested.contains(index))
            else {
                continue;
            };
            let ruling = match entry
                .get("resolution")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .trim()
                .to_lowercase()
                .as_str()
            {
                "kept" => Ruling::Kept,
                "discarded" => Ruling::Discarded,
                "modified" => match entry.get("relation").and_then(|v| v.as_str()) {
                    Some(relation) if !relation.trim().is_empty() => {
                        Ruling::Modified(relation.trim().to_string())
                    }
                    _ => Ruling::Kept,
                },
                _ => continue,
            };
            let stricter = rulings
                .get(&index)
                .map_or(true, |seen| ruling.rank() > seen.rank());
            if stricter {
                rulings.insert(index, ruling);
            }
        }
        let discarded = rulings
            .values()
            .filter(|ruling| **ruling == Ruling::Discarded)
            .count();
        (discarded < contested.len()).then_some(rulings)
    }
}

#[cfg(all(test, feature = "graph"))]
mod tests {
    use super::adjudication::*;
    use super::*;
    use crate::flow_engine::dispatchers::llm::{LlmDispatcher, LlmRequest, LlmResponse};
    use crate::flow_engine::envelope::{
        ChatMessageContent, FinishReason, LlmStreamChunk, TokenUsage,
    };
    use crate::flow_engine::node_adapter::test_support::{stub_ctx, stub_graph};
    use crate::flow_engine::node_adapters::graph_extract::extraction::Step;
    use crate::services::graph::{MENTION_REL, PASSAGE_LABEL};
    use futures::stream::BoxStream;
    use serde_json::json;
    use std::collections::BTreeSet;
    use std::sync::{Arc, Mutex};

    /// Answers by the system prompt of the call and keeps what it was asked.
    struct ScriptedLlm {
        detection: String,
        resolution: String,
        asked: Mutex<Vec<(String, String)>>,
    }

    impl ScriptedLlm {
        fn new(detection: &str, resolution: &str) -> Arc<Self> {
            Arc::new(Self {
                detection: detection.into(),
                resolution: resolution.into(),
                asked: Mutex::new(Vec::new()),
            })
        }
        fn asked(&self) -> Vec<(String, String)> {
            self.asked.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl LlmDispatcher for ScriptedLlm {
        async fn execute_chat(&self, req: LlmRequest) -> Result<LlmResponse> {
            let text = |i: usize| match &req.messages[i].content {
                ChatMessageContent::Text(text) => text.clone(),
                ChatMessageContent::Parts(_) => String::new(),
            };
            let system = text(0);
            self.asked.lock().unwrap().push((system.clone(), text(1)));
            Ok(LlmResponse {
                model: None,
                audio: None,
                content: if system == "detect" {
                    self.detection.clone()
                } else {
                    self.resolution.clone()
                },
                reasoning_content: None,
                usage: TokenUsage::default(),
                finish_reason: FinishReason::Stop,
                tool_calls: Vec::new(),
            })
        }
        async fn stream_chat(
            &self,
            _req: LlmRequest,
        ) -> Result<BoxStream<'static, Result<LlmStreamChunk>>> {
            unreachable!("graph_conflicts uses execute_chat only");
        }
    }

    fn step(prompt: &str) -> Step {
        Step {
            model: "m".into(),
            system_prompt: prompt.into(),
            temperature: 0.0,
            max_tokens: None,
            reasoning_effort: None,
        }
    }

    fn node(config: serde_json::Value) -> FlowNode {
        FlowNode {
            id: "gc1".into(),
            node_type: NODE_TYPE.into(),
            config,
            position: None,
            label: None,
            region: None,
        }
    }

    const ORG: &str = "org-1";
    const ADDON: &str = "ps-p1";
    const KG: &str = "kg_active";

    /// Two documents disagree about where Norda has its seat; a third fact of
    /// another relation stands alone.
    fn seeded(home: &std::path::Path) -> Arc<crate::services::graph::GraphManager> {
        let graph = stub_graph();
        graph.ensure_collection_at(ORG, ADDON, KG, home).unwrap();
        let entity = |id: &str, name: &str, kind: &str, doc: &str| {
            graph
                .upsert_node_with_quota(
                    ORG,
                    ADDON,
                    KG,
                    id,
                    kind,
                    &json!({ "name": name }).to_string(),
                    &json!({ "doc_ids": [doc] }).to_string(),
                )
                .unwrap();
        };
        entity("norda", "Norda", "spółka", "a");
        entity("gdynia", "Gdynia", "miejsce", "a");
        entity("sopot", "Sopot", "Miejsce", "b");
        entity("baltica", "Baltica", "spółka", "a");
        let fact = |src: &str, rel: &str, dst: &str, doc: &str| {
            graph
                .upsert_edge_with_quota(
                    ORG,
                    ADDON,
                    KG,
                    src,
                    rel,
                    dst,
                    1.0,
                    "{}",
                    &json!({ "doc_ids": [doc] }).to_string(),
                )
                .unwrap();
        };
        fact("norda", "ma_siedzibe_w", "gdynia", "a");
        fact("norda", "ma_siedzibe_w", "sopot", "b");
        fact("norda", "nalezy_do", "baltica", "a");
        let passage = |doc: &str, text: &str, names: &[&str]| {
            let id = format!("passage:{doc}:0");
            let provenance = json!({ "doc_ids": [doc] }).to_string();
            graph
                .upsert_node_with_quota(
                    ORG,
                    ADDON,
                    KG,
                    &id,
                    PASSAGE_LABEL,
                    &json!({ "text": text, "index": 0 }).to_string(),
                    &provenance,
                )
                .unwrap();
            for name in names {
                graph
                    .upsert_edge_with_quota(ORG, ADDON, KG, &id, MENTION_REL, name, 1.0, "{}", &provenance)
                    .unwrap();
            }
        };
        passage("a", "Norda ma siedzibę w Gdyni od 2020 roku.", &["norda", "gdynia"]);
        passage("b", "Dawna siedziba Nordy mieściła się w Sopocie.", &["norda", "sopot"]);
        graph
    }

    fn ctx(
        graph: Arc<crate::services::graph::GraphManager>,
        home: &std::path::Path,
        llm: Arc<ScriptedLlm>,
    ) -> ExecutionContext {
        let mut ctx = stub_ctx();
        ctx.org_id = Some(ORG.into());
        ctx.addon_id = Some(ADDON.into());
        ctx.graph = graph;
        ctx.graph_home = Some(home.to_path_buf());
        ctx.llm = llm;
        ctx
    }

    fn facts(graph: &crate::services::graph::GraphManager) -> Vec<(String, String)> {
        let shown = graph.snapshot(ORG, ADDON, KG, 100).unwrap().expect("collection");
        let mut facts: Vec<(String, String)> = shown
            .edges
            .iter()
            .map(|(_, rel, dst)| (rel.clone(), dst.clone()))
            .collect();
        facts.sort();
        facts
    }

    const HARD_CONFLICT: &str = r#"{"predicate":"moment_unique","conflicts":[{"facts":[1,2],"type":"mutual","hard":true,"confidence":0.95}]}"#;

    #[tokio::test]
    async fn a_contradicted_fact_is_discarded_on_the_evidence() {
        let home = tempfile::tempdir().unwrap();
        let graph = seeded(home.path());
        let llm = ScriptedLlm::new(
            HARD_CONFLICT,
            r#"{"resolved":[{"id":1,"resolution":"kept"},{"id":2,"resolution":"discarded"}]}"#,
        );
        let ctx = ctx(graph.clone(), home.path(), llm.clone());

        let out = adjudicate(
            &node(json!({})),
            &FlowEnvelope::empty(),
            &ctx,
            &step("detect"),
            Some(&step("resolve")),
            FlowEnvelope::empty(),
        )
        .await
        .unwrap();

        assert_eq!(out.meta.get("graph_conflicts"), Some(&json!(1)));
        assert_eq!(out.meta.get("graph_conflict_discarded"), Some(&json!(1)));
        assert_eq!(
            facts(&graph),
            vec![
                ("ma_siedzibe_w".to_string(), "gdynia".to_string()),
                ("nalezy_do".to_string(), "baltica".to_string()),
            ]
        );
        let asked = llm.asked();
        assert_eq!(asked.len(), 2, "one group: one detection, one resolution");
        assert!(asked[0].1.contains("Sopot") && !asked[0].1.contains("Baltica"));
        // The resolution reads each fact next to the fragment it came from.
        assert!(asked[1].1.contains("od 2020 roku") && asked[1].1.contains("Dawna siedziba"));

        // A ruled group is not sent to a model again.
        adjudicate(
            &node(json!({})),
            &FlowEnvelope::empty(),
            &ctx,
            &step("detect"),
            Some(&step("resolve")),
            FlowEnvelope::empty(),
        )
        .await
        .unwrap();
        assert_eq!(llm.asked().len(), 2);
    }

    #[tokio::test]
    async fn a_rewritten_fact_keeps_both_claims_apart() {
        let home = tempfile::tempdir().unwrap();
        let graph = seeded(home.path());
        let llm = ScriptedLlm::new(
            HARD_CONFLICT,
            r#"{"resolved":[{"id":1,"resolution":"kept"},{"id":2,"resolution":"modified","relation":"miała siedzibę w [dawniej]"}]}"#,
        );
        let ctx = ctx(graph.clone(), home.path(), llm);

        let out = adjudicate(
            &node(json!({})),
            &FlowEnvelope::empty(),
            &ctx,
            &step("detect"),
            Some(&step("resolve")),
            FlowEnvelope::empty(),
        )
        .await
        .unwrap();

        assert_eq!(out.meta.get("graph_conflict_modified"), Some(&json!(1)));
        assert_eq!(
            facts(&graph),
            vec![
                ("ma_siedzibe_w".to_string(), "gdynia".to_string()),
                ("miala_siedzibe_w_dawniej".to_string(), "sopot".to_string()),
                ("nalezy_do".to_string(), "baltica".to_string()),
            ]
        );
    }

    #[tokio::test]
    async fn facts_that_can_all_hold_are_left_alone() {
        let home = tempfile::tempdir().unwrap();
        let graph = seeded(home.path());
        let llm = ScriptedLlm::new(
            r#"{"predicate":"multi_valued","conflicts":[{"facts":[1,2],"type":"none","hard":false,"confidence":0.9}]}"#,
            "unused",
        );
        let ctx = ctx(graph.clone(), home.path(), llm.clone());

        let out = adjudicate(
            &node(json!({})),
            &FlowEnvelope::empty(),
            &ctx,
            &step("detect"),
            Some(&step("resolve")),
            FlowEnvelope::empty(),
        )
        .await
        .unwrap();

        assert_eq!(out.meta.get("graph_conflicts"), Some(&json!(0)));
        assert_eq!(facts(&graph).len(), 3);
        assert_eq!(llm.asked().len(), 1, "no conflict, no resolution call");
    }

    #[tokio::test]
    async fn one_document_alone_is_skipped_when_only_documents_are_compared() {
        let home = tempfile::tempdir().unwrap();
        let graph = seeded(home.path());
        graph
            .delete_edge_in(ORG, ADDON, KG, "norda", "ma_siedzibe_w", "sopot")
            .unwrap();
        graph
            .upsert_edge_with_quota(
                ORG,
                ADDON,
                KG,
                "norda",
                "ma_siedzibe_w",
                "baltica",
                1.0,
                "{}",
                r#"{"doc_ids":["a"]}"#,
            )
            .unwrap();
        let llm = ScriptedLlm::new(HARD_CONFLICT, "unused");
        let ctx = ctx(graph, home.path(), llm.clone());

        adjudicate(
            &node(json!({ "within_document": false, "group_by": "relation" })),
            &FlowEnvelope::empty(),
            &ctx,
            &step("detect"),
            None,
            FlowEnvelope::empty(),
        )
        .await
        .unwrap();
        assert!(llm.asked().is_empty());
    }

    #[tokio::test]
    async fn one_claim_worded_as_two_relations_is_one_group() {
        let home = tempfile::tempdir().unwrap();
        let graph = seeded(home.path());
        graph
            .delete_edge_in(ORG, ADDON, KG, "norda", "ma_siedzibe_w", "sopot")
            .unwrap();
        graph
            .upsert_edge_with_quota(
                ORG,
                ADDON,
                KG,
                "norda",
                "znajduje_sie_w",
                "sopot",
                1.0,
                "{}",
                r#"{"doc_ids":["b"]}"#,
            )
            .unwrap();
        let by = |group_by: &str| {
            let limits_node = node(json!({ "group_by": group_by }));
            let llm = ScriptedLlm::new(r#"{"conflicts":[]}"#, "unused");
            let ctx = ctx(graph.clone(), home.path(), llm.clone());
            async move {
                adjudicate(
                    &limits_node,
                    &FlowEnvelope::empty(),
                    &ctx,
                    &step("detect"),
                    None,
                    FlowEnvelope::empty(),
                )
                .await
                .unwrap();
                llm.asked()
            }
        };
        assert!(by("relation").await.is_empty(), "two relation names, no group");
        let asked = by("target_type").await;
        assert_eq!(asked.len(), 1);
        assert!(asked[0].1.contains("Gdynia") && asked[0].1.contains("Sopot"));
        assert!(!asked[0].1.contains("Baltica"), "another type, another group");
    }

    #[test]
    fn detection_counts_only_confident_hard_conflicts() {
        let raw = r#"{"conflicts":[
            {"facts":[1,2],"type":"mutual","hard":true,"confidence":0.6},
            {"facts":[2,3],"type":"duplicate","hard":true,"confidence":0.99},
            {"facts":[3,4],"type":"temporal","hard":false,"confidence":0.99},
            {"facts":[4,9],"type":"mutual","hard":true,"confidence":0.99},
            {"facts":[1,4],"type":"Granularity","hard":true,"confidence":0.9}
        ]}"#;
        let found = parse_detection(raw, 4, 0.85).expect("readable");
        assert_eq!(found.facts, BTreeSet::from([0, 3]));
        assert_eq!(found.kinds, BTreeSet::from(["granularity".to_string()]));
        assert!(parse_detection("no json here", 4, 0.85).is_none());
    }

    #[test]
    fn resolution_never_forgets_every_contested_fact() {
        let contested = BTreeSet::from([0, 1]);
        let all_gone = r#"{"resolved":[{"id":1,"resolution":"discarded"},{"id":2,"resolution":"discarded"}]}"#;
        assert!(parse_resolution(all_gone, &contested).is_none());
        let strictest = r#"{"resolved":[{"id":1,"resolution":"kept"},{"id":1,"resolution":"discarded"},{"id":7,"resolution":"discarded"}]}"#;
        let rulings = parse_resolution(strictest, &contested).expect("readable");
        assert_eq!(rulings.get(&0), Some(&Ruling::Discarded));
        assert_eq!(rulings.len(), 1);
    }
}
