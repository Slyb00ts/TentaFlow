// =============================================================================
// Plik: addon/host_functions/web_research.rs
// Opis: Addon host function for the Core web research service: search, read URL
//       and read search results. The ABI is the typed CBOR of
//       `tentaflow_sdk_spec::protocol::web_research`; the service keeps its own
//       types, converted here.
// =============================================================================

use super::abi_helpers::PayloadKind;
use super::cbor_io::{read_input_cbor, write_cbor_capped};
use super::{audit_log_with_risk, check_permission, get_memory, AddonState, WasmCaller};
use crate::addon::errors::AbiError;
use crate::addon::rate_limiter::ResourceType;
use crate::audit::RiskClass;
use crate::db::DbPool;
use crate::routing::router::Router;
use crate::web_research::{
    self, ReadMode, ReadSearchResultsRequest, ReadUrlRequest, SearchProviderConfig,
    WebResearchRequest,
};
use std::sync::Arc;
use tentaflow_protocol::mesh::{MeshCommandResponsePayload, MeshCommandType};
use tentaflow_sdk_spec::{
    WebPage, WebReadMode, WebResearchInput, WebResearchOutput, WebSearchHit, WebSearchProvider,
    WebSearchProviderKind, WebSearchResults, WebSkippedResult,
};

const PERM_WEB_RESEARCH: &str = "web.research";

/// Model alias the pages of one search are ranked with - the same reranker the
/// knowledge search uses (`rag-reranker`, the Polish cross-encoder by default).
const RERANK_ALIAS: &str = crate::flow_engine::node_adapters::reranker::DEFAULT_MODEL_ALIAS;

/// Text of one page the reranker reads. The opening of a page decides whether
/// it is about the question, and 20 pages of 8000 characters rank in ~0.6 s.
const RERANK_CHARS: usize = 8_000;

/// What a read needs from the addon's state: the local service registry, the
/// mesh for a service that runs on another node, and who is asking, for the
/// reranker call. Owned rather than borrowed from `AddonState` so the pages of
/// one search can be read on their own threads.
#[derive(Clone)]
struct Services {
    db: DbPool,
    router: Option<Arc<Router>>,
    addon_id: String,
    org_id: Option<String>,
    user_id: Option<String>,
    provenance: crate::addon::AddonCallProvenance,
}

impl Services {
    fn of(state: &AddonState) -> Self {
        Self {
            db: state.db.clone(),
            router: state.router.clone(),
            addon_id: state.addon_id.clone(),
            org_id: state.org_id.clone(),
            user_id: state.user_id.clone(),
            provenance: state.call_provenance.clone(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn web_research_v1(
    mut caller: WasmCaller<'_, AddonState>,
    input_ptr: i32,
    input_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return AbiError::Operation.as_i32(),
    };

    if !check_permission(caller.data(), PERM_WEB_RESEARCH, None) {
        audit_web_research(
            caller.data(),
            "web_research.call",
            "denied",
            Some("missing_permission"),
        );
        return AbiError::Permission.as_i32();
    }

    let input: WebResearchInput = match read_input_cbor(
        &memory,
        &caller,
        input_ptr,
        input_len,
        PayloadKind::ServiceCall,
    ) {
        Ok(v) => v,
        Err(e) => {
            audit_web_research(
                caller.data(),
                "web_research.call",
                "error",
                Some("invalid_input"),
            );
            return e.as_i32();
        }
    };

    if let Some(ref rate_limiter) = caller.data().rate_limiter {
        let addon_id = caller.data().addon_id.clone();
        if rate_limiter
            .check(&addon_id, ResourceType::HttpRequests)
            .is_err()
        {
            audit_web_research(
                caller.data(),
                "web_research.call",
                "error",
                Some("rate_limit_exceeded"),
            );
            return AbiError::QuotaExceeded.as_i32();
        }
        rate_limiter.record_usage(&addon_id, ResourceType::HttpRequests, 1);
    }

    let request = service_request(input, caller.data().user_id.clone());
    let output = match execute_request(caller.data(), request).and_then(output_of) {
        Ok(output) => {
            audit_web_research(caller.data(), "web_research.call", "ok", None);
            output
        }
        Err(e) => {
            audit_web_research(
                caller.data(),
                "web_research.call",
                "error",
                Some("operation_failed"),
            );
            WebResearchOutput {
                error: Some(e.to_string()),
                ..Default::default()
            }
        }
    };

    write_cbor_capped(
        &memory,
        &mut caller,
        &output,
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::ServiceCall,
    )
}

/// The service request of an addon's input. The browser context of a page
/// read is always the calling user's: the addon does not choose it.
fn service_request(input: WebResearchInput, user_id: Option<String>) -> WebResearchRequest {
    let mode = |m: Option<WebReadMode>| match m.unwrap_or(WebReadMode::Auto) {
        WebReadMode::Auto => ReadMode::Auto,
        WebReadMode::Static => ReadMode::Static,
        WebReadMode::Browser => ReadMode::Browser,
    };
    let size = |v: Option<u32>, default: usize| v.map_or(default, |n| n as usize);
    match input {
        WebResearchInput::Search {
            query,
            limit,
            provider,
            language,
            time_range,
        } => WebResearchRequest::Search(web_research::SearchRequest {
            query,
            limit: size(limit, web_research::default_limit()),
            provider: provider.map(provider_config),
            language,
            time_range: time_range.map(|t| t.as_str().to_string()),
        }),
        WebResearchInput::ReadUrl {
            url,
            max_chars,
            mode: m,
        } => WebResearchRequest::ReadUrl(ReadUrlRequest {
            url,
            max_chars: size(max_chars, web_research::default_max_chars()),
            mode: mode(m),
            user_id,
        }),
        WebResearchInput::ReadSearchResults {
            query,
            search_limit,
            read_limit,
            max_chars_per_page,
            provider,
            mode: m,
            question,
        } => WebResearchRequest::ReadSearchResults(ReadSearchResultsRequest {
            query,
            question,
            search_limit: size(search_limit, web_research::default_limit()),
            read_limit: size(read_limit, web_research::default_read_limit()),
            max_chars_per_page: size(max_chars_per_page, web_research::default_max_chars()),
            provider: provider.map(provider_config),
            mode: mode(m),
            user_id,
        }),
    }
}

fn provider_config(provider: WebSearchProvider) -> SearchProviderConfig {
    match provider {
        WebSearchProvider::Searxng { base_url } => SearchProviderConfig::Searxng {
            base_url,
            internal: false,
        },
        WebSearchProvider::Brave { endpoint, api_key } => {
            SearchProviderConfig::Brave { endpoint, api_key }
        }
        WebSearchProvider::Tavily {
            endpoint,
            api_key,
            search_depth,
        } => SearchProviderConfig::Tavily {
            endpoint,
            api_key,
            search_depth: search_depth.map(|d| d.as_str().to_string()),
        },
        WebSearchProvider::Duckduckgo { endpoint } => SearchProviderConfig::Duckduckgo { endpoint },
    }
}

fn output_of(
    response: web_research::WebResearchResponse,
) -> web_research::Result<WebResearchOutput> {
    Ok(match response {
        web_research::WebResearchResponse::Search(search) => WebResearchOutput {
            search: Some(search_results(search)?),
            ..Default::default()
        },
        web_research::WebResearchResponse::ReadUrl(page) => WebResearchOutput {
            pages: vec![web_page(page)],
            ..Default::default()
        },
        web_research::WebResearchResponse::ReadSearchResults(read) => WebResearchOutput {
            search: Some(search_results(read.search)?),
            pages: read.pages.into_iter().map(web_page).collect(),
            skipped: read
                .skipped
                .into_iter()
                .map(|s| WebSkippedResult {
                    url: s.url,
                    reason: s.reason,
                })
                .collect(),
            error: None,
        },
    })
}

fn search_results(search: web_research::SearchResponse) -> web_research::Result<WebSearchResults> {
    let provider = WebSearchProviderKind::from_name(&search.provider).ok_or_else(|| {
        web_research::WebResearchError::SearchProvider(format!(
            "unknown search provider '{}'",
            search.provider
        ))
    })?;
    Ok(WebSearchResults {
        query: search.query,
        provider,
        results: search
            .results
            .into_iter()
            .map(|r| WebSearchHit {
                title: r.title,
                url: r.url,
                snippet: r.snippet,
                source: r.source,
                rank: u32::try_from(r.rank).unwrap_or(u32::MAX),
            })
            .collect(),
    })
}

fn web_page(page: web_research::ReadPageResult) -> WebPage {
    WebPage {
        url: page.url,
        final_url: page.final_url,
        title: page.title,
        text: page.text,
        excerpt: page.excerpt,
        status: page.status,
        content_type: page.content_type,
        fetched_at: page.fetched_at,
        method: page.extraction.method,
        char_count: page.extraction.char_count as u64,
        word_count: page.extraction.word_count as u64,
        quality_score: page.extraction.quality_score,
        truncated: page.extraction.truncated,
    }
}

fn execute_request(
    state: &AddonState,
    request: WebResearchRequest,
) -> web_research::Result<web_research::WebResearchResponse> {
    let state = &Services::of(state);
    match request {
        WebResearchRequest::Search(req) => {
            execute_search_request(state, req).map(web_research::WebResearchResponse::Search)
        }
        WebResearchRequest::ReadUrl(req) => {
            execute_read_url_request(state, req).map(web_research::WebResearchResponse::ReadUrl)
        }
        WebResearchRequest::ReadSearchResults(req) => {
            execute_read_search_results_request(state, req)
        }
    }
}

fn execute_remote_request(
    state: &Services,
    target_node: String,
    request: WebResearchRequest,
) -> web_research::Result<web_research::WebResearchResponse> {
    let router = state.router.as_ref().ok_or_else(|| {
        web_research::WebResearchError::SearchProvider(
            "mesh web research requires router context".to_string(),
        )
    })?;
    let mesh = router.mesh_manager().ok_or_else(|| {
        web_research::WebResearchError::SearchProvider(
            "mesh web research requires mesh manager".to_string(),
        )
    })?;
    let request_json = serde_json::to_string(&request)
        .map_err(|e| web_research::WebResearchError::Serialization(e.to_string()))?;
    let response = tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(
            mesh.send_command(&target_node, MeshCommandType::WebResearch { request_json }),
        )
    })
    .map_err(|e| web_research::WebResearchError::SearchProvider(format!("mesh command: {}", e)))?;
    if !response.ok {
        return Err(web_research::WebResearchError::SearchProvider(
            response
                .error
                .unwrap_or_else(|| "remote web research failed".to_string()),
        ));
    }
    match response.payload {
        MeshCommandResponsePayload::WebResearchResult { response_json } => {
            serde_json::from_str(&response_json)
                .map_err(|e| web_research::WebResearchError::Serialization(e.to_string()))
        }
        _ => Err(web_research::WebResearchError::SearchProvider(
            "remote web research returned unexpected payload".to_string(),
        )),
    }
}

fn execute_search_request(
    state: &Services,
    mut req: web_research::SearchRequest,
) -> web_research::Result<web_research::SearchResponse> {
    if req.provider.is_some() {
        return web_research::search::search(&req);
    }
    // Try every local SearXNG, not just the first one the registry reports as
    // running: a row whose container is gone keeps that status, and it used to
    // shadow a healthy instance sitting right behind it. Falling through to the
    // next candidate (and finally to mesh / public search) is what makes local
    // search survive a stale row.
    let mut local_error = None;
    for provider in web_research::resolve_local_searxng_providers(&state.db) {
        req.provider = Some(provider);
        match web_research::search::search(&req) {
            Ok(response) => return Ok(response),
            Err(e) => local_error = Some(e),
        }
    }
    req.provider = None;
    if let Some(e) = local_error {
        tracing::warn!("web research: every local searxng candidate failed: {}", e);
    }
    if let Some(target_node) = find_remote_service_node(state, "searxng") {
        return match execute_remote_request(state, target_node, WebResearchRequest::Search(req))? {
            web_research::WebResearchResponse::Search(response) => Ok(response),
            _ => Err(web_research::WebResearchError::SearchProvider(
                "remote search returned unexpected payload".to_string(),
            )),
        };
    }
    req.provider = Some(web_research::default_public_search_provider());
    web_research::search::search(&req)
}

fn execute_read_url_request(
    state: &Services,
    req: ReadUrlRequest,
) -> web_research::Result<web_research::ReadPageResult> {
    match req.mode {
        ReadMode::Static => web_research::reader::read_url(&req),
        ReadMode::Browser => execute_browser_read_url_request(state, req),
        ReadMode::Auto => execute_auto_read_url_request(state, req),
    }
}

fn execute_auto_read_url_request(
    state: &Services,
    req: ReadUrlRequest,
) -> web_research::Result<web_research::ReadPageResult> {
    match execute_browser_read_url_request(state, req.clone()) {
        Ok(page) => Ok(page),
        Err(_) => web_research::reader::read_url(&req),
    }
}

fn execute_browser_read_url_request(
    state: &Services,
    req: ReadUrlRequest,
) -> web_research::Result<web_research::ReadPageResult> {
    if let Ok(endpoint) = web_research::resolve_local_browser_renderer_endpoint(&state.db) {
        return web_research::browser_renderer::read_url(&endpoint, &req);
    }
    if let Some(target_node) = find_remote_service_node(state, "browser-renderer") {
        return match execute_remote_request(state, target_node, WebResearchRequest::ReadUrl(req))? {
            web_research::WebResearchResponse::ReadUrl(response) => Ok(response),
            _ => Err(web_research::WebResearchError::SearchProvider(
                "remote browser renderer returned unexpected payload".to_string(),
            )),
        };
    }
    Err(web_research::WebResearchError::SearchProvider(
        "no running browser-renderer service found".to_string(),
    ))
}

fn execute_read_search_results_request(
    state: &Services,
    req: ReadSearchResultsRequest,
) -> web_research::Result<web_research::WebResearchResponse> {
    let search = execute_search_request(
        state,
        web_research::SearchRequest {
            query: req.query.clone(),
            limit: req.search_limit,
            provider: req.provider.clone(),
            language: None,
            time_range: None,
        },
    )?;
    let services = state.clone();
    // The pages are read on their own threads; a renderer on another node is
    // reached through the mesh, which blocks on this runtime.
    let runtime = tokio::runtime::Handle::try_current().ok();
    let (pages, skipped) = web_research::read_ranked(&search.results, &req, move |page_req| {
        let _runtime = runtime.as_ref().map(|handle| handle.enter());
        let page = execute_read_url_request(&services, page_req.clone())?;
        if is_navigation_page(&page.text) {
            // Read fine, carries nothing to read. A landing page returns its
            // own menu, and taking the first N results meant a research
            // finding held "Store Shop Mac iPad iPhone" - non-empty and
            // worthless, which reads as success. Skipping lets the next
            // candidate, usually the article the query was really about,
            // take its place.
            return Err(web_research::WebResearchError::Extraction(
                "navigation page, no readable content".to_string(),
            ));
        }
        Ok(page)
    });
    let question = req.question.as_deref().unwrap_or(&req.query);
    let pages = best_pages(state, question, pages, req.read_limit.clamp(1, 25));

    Ok(web_research::WebResearchResponse::ReadSearchResults(
        web_research::ReadSearchResultsResponse {
            query: req.query,
            search,
            pages,
            skipped,
        },
    ))
}

/// The `limit` pages that best answer `question`, best first.
///
/// Every candidate was read, so which pages reach the agent is decided here, by
/// content: search rank is a guess from a title and a snippet, and taking the
/// pages that loaded first would pick by server speed. Without a reachable
/// reranker the pages keep search rank order, so research degrades to what it
/// was rather than failing.
fn best_pages(
    state: &Services,
    question: &str,
    pages: Vec<web_research::ReadPageResult>,
    limit: usize,
) -> Vec<web_research::ReadPageResult> {
    let mut pages = if pages.len() > 1 {
        match rerank_pages(state, question, &pages) {
            Ok(scores) => {
                let mut scored: Vec<_> = scores.into_iter().zip(pages).collect();
                scored.sort_by(|a, b| b.0.total_cmp(&a.0));
                scored.into_iter().map(|(_, page)| page).collect()
            }
            Err(e) => {
                tracing::warn!("web research: pages kept in search order, reranker failed: {e}");
                pages
            }
        }
    } else {
        pages
    };
    pages.truncate(limit);
    pages
}

/// One reranker score per page, in the order of `pages`.
fn rerank_pages(
    state: &Services,
    question: &str,
    pages: &[web_research::ReadPageResult],
) -> anyhow::Result<Vec<f32>> {
    let executor = state
        .router
        .as_ref()
        .and_then(|router| router.executor())
        .ok_or_else(|| anyhow::anyhow!("model runtime not available"))?;
    let documents: Vec<String> = pages
        .iter()
        .map(|page| {
            let body: String = page.text.chars().take(RERANK_CHARS).collect();
            // The title says what the page is about even when its body opens
            // with something else.
            format!("{}\n{}", page.title, body)
        })
        .collect();
    let request = crate::api::openai::types::RerankRequest {
        model: RERANK_ALIAS.to_string(),
        query: question.to_string(),
        documents,
        top_n: None,
    };
    // The administrator chose the model behind the alias, not this person.
    let user = state
        .user_id
        .clone()
        .map(|id| crate::auth::acl::UserContext::new(id, "user").with_model_from_settings());
    let mut ctx = crate::services::runtime::context::ExecutionContext::new(
        user,
        state.provenance.origin,
        state.provenance.actor_for(&state.addon_id),
    )
    .with_addon_identity(Some(state.addon_id.clone()), state.org_id.clone());
    ctx.join_run(
        state.provenance.parent.as_ref(),
        Some(&state.provenance.caller(&state.addon_id)),
    );
    // The pages come from the web and not from what the run has read.
    ctx.lineage = ctx.lineage.without_sources();
    let response = tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(executor.execute_rerank(request, &mut ctx))
    })
    .map_err(|e| e.into_anyhow())?;

    let mut scores = vec![f32::NEG_INFINITY; pages.len()];
    for entry in response.results {
        let slot = scores
            .get_mut(entry.index)
            .ok_or_else(|| anyhow::anyhow!("reranker index {} out of range", entry.index))?;
        *slot = entry.relevance_score;
    }
    Ok(scores)
}

/// Whether extracted text is a navigation menu rather than content.
///
/// Menus are many very short lines - one or two words per link - while prose
/// runs long and carries sentence punctuation. Averaging words per line
/// separates the two cleanly and needs no tuning per site, unlike the extractor
/// quality scores, which are on different scales for the static and browser
/// paths and cannot be compared against one threshold.
fn is_navigation_page(text: &str) -> bool {
    // Judge the OPENING of the page, not its whole body. A caller quotes the
    // first characters, so that is the part that decides whether the page is
    // worth quoting - and averaging over everything hid the problem: apple.com
    // opens with 131 lines of menu, then enough later text to pull the whole
    // page's average above any sane threshold, so the check passed a page whose
    // usable part was pure navigation.
    const JUDGED_CHARS: usize = 2_500;
    let head: String = text.chars().take(JUDGED_CHARS).collect();
    let lines: Vec<&str> = head
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    // Too little text to judge; let the caller decide on the content itself.
    if lines.len() < 15 {
        return false;
    }
    let words: usize = lines.iter().map(|l| l.split_whitespace().count()).sum();
    let words_per_line = words as f32 / lines.len() as f32;
    // Three is generous: a link label is one or two words, a sentence many more.
    words_per_line < 3.0
}

#[cfg(test)]
mod navigation_tests {
    use super::is_navigation_page;

    /// The exact shape a research finding came back holding: apple.com's own
    /// menu, one link per line, reported as a successful read.
    #[test]
    fn a_menu_is_recognised() {
        let menu = [
            "Apple",
            "Store",
            "Shop",
            "Mac",
            "iPad",
            "iPhone",
            "Apple Watch",
            "AirPods",
            "Accessories",
            "Find a Store",
            "Order Status",
            "Financing",
            "Education",
            "Business",
            "Government",
            "Explore Mac",
            "MacBook Air",
        ]
        .join("\n");

        assert!(is_navigation_page(&menu));
    }

    #[test]
    fn prose_is_not_a_menu() {
        let prose = (0..20)
            .map(|i| {
                format!("Zdanie numer {i} opisuje parametr techniczny urzadzenia i jego wartosc.")
            })
            .collect::<Vec<_>>()
            .join("\n");

        assert!(!is_navigation_page(&prose));
    }

    /// The case that slipped through: a page whose OPENING is 131 lines of menu
    /// but whose later text lifts the whole-page average above the threshold.
    /// The caller quotes the opening, so the opening is what must be judged.
    #[test]
    fn a_menu_followed_by_prose_is_still_rejected() {
        let mut page = vec!["Apple".to_string(); 130];
        page.extend((0..40).map(|i| {
            format!("Akapit {i} zawiera pelne zdanie z wieloma slowami opisujacymi produkt i jego parametry.")
        }));

        assert!(is_navigation_page(&page.join("\n")));
    }

    /// A short page is not judged: a specification table can be terse, and
    /// rejecting it would throw away the very content worth reading.
    #[test]
    fn a_short_page_is_left_alone() {
        let short = ["A", "B", "C"].join("\n");

        assert!(!is_navigation_page(&short));
    }
}

fn find_remote_service_node(state: &Services, engine_id: &str) -> Option<String> {
    let router = state.router.as_ref()?;
    let guard = router.service_manager().mesh_services_registry.read();
    let registry = guard.as_ref()?;
    let local_node_id = registry.local().node_id.clone();
    let mut degraded = None;
    for svc in registry.visible_services() {
        if svc.node_id == local_node_id
            || svc.engine_id != engine_id
            || svc.paused
            || svc.endpoint_url.is_none()
        {
            continue;
        }
        match svc.status.as_str() {
            "running" => return Some(svc.node_id),
            "degraded" if degraded.is_none() => degraded = Some(svc.node_id),
            _ => {}
        }
    }
    degraded
}

fn audit_web_research(state: &AddonState, action: &str, result: &str, reason: Option<&str>) {
    audit_log_with_risk(
        state,
        action,
        Some("web_research"),
        None,
        RiskClass::A,
        None,
        None,
        result,
        reason,
    );
}
