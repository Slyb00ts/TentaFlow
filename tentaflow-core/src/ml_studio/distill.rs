// ===== File: ml_studio/distill.rs - generowanie datasetu destylacji =====
//
// Flow: zbierz PYTANIA (import istniejacego datasetu ALBO generacja modelem z
// promptu usera) -> dla kazdego pytania odpytaj TEACHER model po ODPOWIEDZ ->
// zapisz pary (question, answer) jako nowy dataset (kind="distill_qa", JSONL).
// Odpowiedzi teachera sa etykietami treningowymi ucznia (destylacja/KD lub SFT).
//
// Robota idzie w tle (tokio::spawn); UI odpytuje postep przez
// `MlStudioDistillGenerateStatusRequest` (progress + podglad par). Postep zyje
// w mapie in-memory kluczowanej dataset_id; wynik zapisywany raz na koniec.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::routing::router::Router;
use crate::auth::acl::UserContext;
use crate::compliance::governance::{catalog, digest, training};
use super::infer::{run_chat, Inference};
use tentaflow_protocol::compliance::TaskInput;
use tentaflow_protocol::{MlStudioDistillGenerateRequest, MlStudioDistillQaPair};

/// Stan postepu jednego zadania generowania (in-memory, ephemeral - reset przy
/// restarcie; niedokonczone zadanie trzeba wtedy uruchomic ponownie).
#[derive(Clone)]
pub struct DistillProgress {
    pub status: String, // pending|generating_questions|answering|completed|failed
    pub total: u32,
    pub done: u32,
    pub error: Option<String>,
    pub samples: Vec<MlStudioDistillQaPair>,
}

fn jobs() -> &'static Mutex<HashMap<String, DistillProgress>> {
    static JOBS: OnceLock<Mutex<HashMap<String, DistillProgress>>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Odczyt postepu zadania (dla handlera statusu). None gdy nieznane.
pub fn distill_status(dataset_id: &str) -> Option<DistillProgress> {
    jobs().lock().ok()?.get(dataset_id).cloned()
}

fn set_progress<F: FnOnce(&mut DistillProgress)>(dataset_id: &str, f: F) {
    if let Ok(mut map) = jobs().lock() {
        if let Some(p) = map.get_mut(dataset_id) {
            f(p);
        }
    }
}

/// Tworzy PUSTY dataset (status w profile_json), rejestruje postep i uruchamia
/// generacje w tle. Zwraca `dataset_id` do pollingu statusu.
pub(crate) fn spawn_distill_generation(
    router: Arc<Router>,
    node: String,
    actor: UserContext,
    req: MlStudioDistillGenerateRequest,
) -> anyhow::Result<String> {
    let user_id = &actor.user_id;
    // Pusty dataset od razu - UI ma id do pollingu; raw_data dopiszemy na koncu.
    // POCHODZENIE (distill_meta): kto/czym/jak wygenerowal dane - inaczej po fakcie
    // nie wiadomo, jaki teacher/wariant/prompt stworzyl dataset. Pokazywane w GUI.
    let profile = serde_json::json!({
        "distill_status": "pending",
        "distill_meta": {
            "objective": req.objective.as_deref().unwrap_or("sft"),
            "teacher_model": req.teacher_model,
            "question_source": req.question_source,
            "question_model": req.question_model,
            "generate_prompt": req.generate_prompt,
            "rejected_model": req.rejected_model,
            "answer_instruction": req.answer_instruction,
        }
    })
    .to_string();
    let dataset = super::repository::create_dataset(
        user_id,
        &req.project_id,
        &req.dataset_name,
        "distill_qa",
        0,
        2,
        &profile,
        &[],
    )?;
    let dataset_id = dataset.dataset_id.clone();

    jobs().lock().unwrap().insert(
        dataset_id.clone(),
        DistillProgress {
            status: "pending".to_string(),
            total: 0,
            done: 0,
            error: None,
            samples: Vec::new(),
        },
    );

    let ds_id = dataset_id.clone();
    tokio::spawn(async move {
        if let Err(e) = run_generation(&router, &node, &actor, &ds_id, &req).await {
            set_progress(&ds_id, |p| {
                p.status = "failed".to_string();
                p.error = Some(format!("{e:#}"));
            });
            // Persystujemy status "failed" do profile_json - inaczej dataset zostaje
            // "pending" w bazie i blokada edycji trzyma go na zawsze (mapa in-memory
            // znika po restarcie). Dzięki temu nieudany dataset da się ręcznie naprawić.
            let _ = super::repository::set_dataset_distill_status(&ds_id, "failed");
        }
    });

    Ok(dataset_id)
}

async fn run_generation(
    router: &Arc<Router>,
    node: &str,
    attribution: &UserContext,
    dataset_id: &str,
    req: &MlStudioDistillGenerateRequest,
) -> anyhow::Result<()> {
    let max_tokens = req.max_tokens.unwrap_or(768);
    let user_id = attribution.user_id.as_str();
    let org = attribution.org_id.as_deref().ok_or_else(||anyhow::anyhow!("organization required"))?;
    let db = router.db.as_ref().ok_or_else(||anyhow::anyhow!("evidence unavailable"))?;

    // 1. Zbierz pytania.
    set_progress(dataset_id, |p| {
        p.status = "generating_questions".to_string()
    });
    let (source, questions) = match req.question_source.as_str() {
        "import" => gather_questions_import(db, node, org, user_id, req)?,
        "generate" => {
            let questions = gather_questions_generated(router, req, max_tokens, attribution, dataset_id).await?;
            let hashes = questions.iter().map(|question| digest(question.as_bytes())).collect::<Vec<_>>();
            let version = digest(&serde_json::to_vec(&hashes)?);
            let input = catalog::register(db, org, catalog::Source {
                kind: "generated_questions",
                namespace: &req.project_id,
                native_id: dataset_id,
                name: &req.dataset_name,
                owner: Some(user_id),
                digest: &version,
                source_version: &version,
                manifest: &serde_json::json!({"node":node,"questions":hashes}),
            })?;
            (input, questions.into_iter().enumerate().collect())
        },
        other => anyhow::bail!("nieznane question_source '{other}' (import|generate)"),
    };
    if questions.is_empty() {
        anyhow::bail!("brak pytań do wygenerowania odpowiedzi");
    }
    set_progress(dataset_id, |p| {
        p.status = "answering".to_string();
        p.total = questions.len() as u32;
    });

    // 2. Wariant decyduje o kształcie danych: sft/kd -> (question, answer);
    //    dpo -> (prompt, chosen, rejected) - teacher daje chosen, słabszy model rejected.
    let objective = req
        .objective
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("sft")
        .to_ascii_lowercase();
    let is_dpo = objective == "dpo";

    let mut pairs: Vec<MlStudioDistillQaPair> = Vec::with_capacity(questions.len());
    for (index,question) in questions {
        // An imported row may contain original PII even when the answer does not.
        if req.question_source == "import" {
            let source_id = req.source_dataset_id.as_deref().unwrap_or_default();
            let source = super::repository::get_dataset(user_id, source_id)?
                .ok_or_else(|| anyhow::anyhow!("dataset no longer available"))?;
            require_member(user_id, org, &source.project_id)?;
        }
        require_member(user_id, org, &req.project_id)?;
        let mut row = source.clone();
        row.selection = serde_json::json!({
            "kind":"training_row", "row":index+1, "sha256":digest(question.as_bytes()),
        }).to_string();
        let inference = |operation| Inference {
            actor: attribution, node: None, operation, session: dataset_id, input: Some(row.clone()),
        };
        // Odpowiedź teachera (SFT/KD = answer; DPO = chosen/lepsza).
        let ans_prompt = match &req.answer_instruction {
            Some(instr) if !instr.trim().is_empty() => format!("{}\n\n{}", instr.trim(), question),
            _ => question.clone(),
        };
        let answer = run_chat(
            router,
            &req.teacher_model,
            &ans_prompt,
            max_tokens,
            inference("distill.teacher"),
        )
        .await
        .map_err(|e| anyhow::anyhow!("teacher '{}': {e:#}", req.teacher_model))?
        .trim()
        .to_string();

        // DPO: ODRZUCONA (gorsza) odpowiedź ze słabszego modelu (fallback: teacher z
        // instrukcją „odpowiedz gorzej"). Preferencja chosen>rejected uczy DPO.
        let rejected = if is_dpo {
            let rej_model = req
                .rejected_model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(req.teacher_model.as_str());
            let rej_instr = req
                .rejected_instruction
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(
                    "Odpowiedz celowo SŁABO: krótko, ogólnikowo, bez szczegółów i \
                     uzasadnienia. To ma być gorsza odpowiedź.",
                );
            // Odrzucona odpowiedź na TEN SAM prompt zadania (ans_prompt), tylko z
            // meta-instrukcją „gorzej" - inaczej chosen/rejected/prompt byłyby
            // niespójne (rejected bez answer_instruction, prompt bez instrukcji).
            let rej_prompt = format!("{}\n\n{}", rej_instr, ans_prompt);
            let r =
                run_chat(router, rej_model, &rej_prompt, max_tokens, inference("distill.rejected"))
                    .await
                    .map_err(|e| anyhow::anyhow!("rejected model '{}': {e:#}", rej_model))?;
            Some(r.trim().to_string())
        } else {
            None
        };

        // DPO: zapisany prompt = ans_prompt (to, do czego pasują chosen i rejected).
        // SFT/KD: surowe pytanie (odpowiedź to etykieta pytania; instrukcja to tylko
        // scaffold generacji, uczeń uczy się zadania z samego pytania).
        let record_prompt = if is_dpo { ans_prompt } else { question };
        let pair = MlStudioDistillQaPair {
            question: record_prompt,
            answer,
            rejected,
        };
        pairs.push(pair.clone());
        set_progress(dataset_id, |p| {
            p.done += 1;
            if p.samples.len() < 5 {
                p.samples.push(pair);
            }
        });
    }

    // 3. Zapis JSONL: SFT/KD -> {question, answer}; DPO -> {prompt, chosen, rejected}
    //    (kształt wymagany przez trener DPO - server.py sprawdza te trzy pola).
    let mut jsonl = String::new();
    for pair in &pairs {
        let line = if is_dpo {
            serde_json::json!({
                "prompt": pair.question,
                "chosen": pair.answer,
                "rejected": pair.rejected.clone().unwrap_or_default(),
            })
        } else {
            serde_json::json!({ "question": pair.question, "answer": pair.answer })
        };
        jsonl.push_str(&serde_json::to_string(&line)?);
        jsonl.push('\n');
    }
    require_member(user_id, org, &req.project_id)?;
    super::repository::update_dataset_data(
        user_id,
        dataset_id,
        pairs.len() as u64,
        jsonl.as_bytes(),
    )?;

    let dataset = super::repository::get_dataset(user_id, dataset_id)?
        .ok_or_else(|| anyhow::anyhow!("dataset unavailable"))?;
    training::register(db, node, org, &dataset, jsonl.as_bytes())?;
    set_progress(dataset_id, |p| p.status = "completed".to_string());
    Ok(())
}

/// Import: wyciaga pytania ze zrodlowego datasetu. Obsluguje CSV/TSV/XLSX (kolumna
/// `question_field` albo pierwsza pasujaca/pierwsza) ORAZ JSONL (pole `question_field`,
/// fallback "question"->"prompt"). Format bierzemy z `dataset.kind` (nie zgadujemy).
fn require_member(user: &str, org: &str, project: &str) -> anyhow::Result<()> {
    anyhow::ensure!(super::repository::get_project(user, project)?
        .is_some_and(|p|p.project.org_id == org) && super::repository::member_role(project, user)?.is_some(),
        "project unavailable");
    Ok(())
}

fn gather_questions_import(
    db: &crate::db::DbPool,
    node: &str,
    org: &str,
    user_id: &str,
    req: &MlStudioDistillGenerateRequest,
) -> anyhow::Result<(TaskInput, Vec<(usize, String)>)> {
    let src_id = req
        .source_dataset_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("question_source=import wymaga source_dataset_id"))?;
    let dataset = super::repository::get_dataset(user_id, src_id)?
        .ok_or_else(|| anyhow::anyhow!("dataset źródłowy niedostępny"))?;
    require_member(user_id, org, &dataset.project_id)?;
    let raw = super::repository::get_dataset_raw(user_id, src_id)?;
    let input = training::register(db, node, org, &dataset, &raw)?;
    let field = req.question_field.as_deref().unwrap_or("");
    let kind = dataset.kind.to_ascii_lowercase();

    // Tabela (CSV/TSV/XLSX): wybierz kolumne z pytaniem.
    if matches!(kind.as_str(), "csv" | "tsv" | "xlsx" | "xlsm" | "xls") {
        let filename = format!("dataset.{kind}");
        let (headers, rows) = crate::ml_studio::profile::parse_table(&raw, &filename)?;
        let col = headers
            .iter()
            .position(|h| !field.is_empty() && h.eq_ignore_ascii_case(field))
            .or_else(|| {
                headers.iter().position(|h| {
                    h.eq_ignore_ascii_case("question") || h.eq_ignore_ascii_case("prompt")
                })
            })
            .unwrap_or(0);
        let mut out = Vec::new();
        for (index,row) in rows.into_iter().enumerate() {
            if let Some(v) = row.get(col) {
                let v = v.trim();
                if !v.is_empty() {
                    out.push((index,v.to_string()));
                }
            }
        }
        return Ok((input,out));
    }

    // JSONL/JSON (lub nieznany kind - probujemy JSONL): obiekt per linia.
    let mut out = Vec::new();
    for (index,line) in raw.split(|&b| b == b'\n').enumerate() {
        let line = line.trim_ascii();
        if line.is_empty() {
            continue;
        }
        let v: serde_json::Value = match serde_json::from_slice(line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        // Wybrane pole; fallback: "question" -> "prompt" -> pierwsza wartosc string.
        let q = if !field.is_empty() {
            v.get(field).and_then(|x| x.as_str())
        } else {
            v.get("question")
                .and_then(|x| x.as_str())
                .or_else(|| v.get("prompt").and_then(|x| x.as_str()))
        };
        if let Some(q) = q {
            let q = q.trim();
            if !q.is_empty() {
                out.push((index,q.to_string()));
            }
        }
    }
    Ok((input,out))
}

/// Generacja: model `question_model` dostaje prompt usera i ma wypisac liste pytan
/// (jedno na linie). Parsujemy linie, capujemy do `num_questions`.
async fn gather_questions_generated(
    router: &Arc<Router>,
    req: &MlStudioDistillGenerateRequest,
    max_tokens: u32,
    attribution: &UserContext,
    dataset_id: &str,
) -> anyhow::Result<Vec<String>> {
    let base_prompt = req
        .generate_prompt
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("question_source=generate wymaga generate_prompt"))?;
    let model = req
        .question_model
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&req.teacher_model);
    let n = req.num_questions.unwrap_or(10).clamp(1, 500);

    let prompt = format!(
        "{base_prompt}\n\nWypisz DOKŁADNIE {n} pytań/instrukcji, jedno na linię, bez \
         numeracji, bez komentarzy, bez pustych linii. Każda linia to jedno pytanie."
    );
    let raw = run_chat(router, model, &prompt, max_tokens, Inference {
        actor: attribution, node: None, operation: "distill.questions", session: dataset_id, input: None,
    })
        .await
        .map_err(|e| anyhow::anyhow!("question_model '{model}': {e:#}"))?;

    let out: Vec<String> = raw
        .lines()
        .map(|l| {
            l.trim()
                .trim_start_matches(|c: char| {
                    c.is_ascii_digit() || c == '.' || c == ')' || c == '-'
                })
                .trim()
                .to_string()
        })
        .filter(|l| !l.is_empty())
        .take(n as usize)
        .collect();
    Ok(out)
}
