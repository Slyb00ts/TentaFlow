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
use crate::web_research::{
    self, ReadMode, ReadSearchResultsRequest, ReadUrlRequest, SearchProviderConfig,
    WebResearchRequest,
};
use tentaflow_protocol::mesh::{MeshCommandResponsePayload, MeshCommandType};
use tentaflow_sdk_spec::{
    WebPage, WebReadMode, WebResearchInput, WebResearchOutput, WebSearchHit, WebSearchProvider,
    WebSearchProviderKind, WebSearchResults, WebSkippedResult,
};

const PERM_WEB_RESEARCH: &str = "web.research";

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
        } => WebResearchRequest::ReadSearchResults(ReadSearchResultsRequest {
            query,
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
    state: &AddonState,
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
    state: &AddonState,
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
    state: &AddonState,
    req: ReadUrlRequest,
) -> web_research::Result<web_research::ReadPageResult> {
    match req.mode {
        ReadMode::Static => web_research::reader::read_url(&req),
        ReadMode::Browser => execute_browser_read_url_request(state, req),
        ReadMode::Auto => execute_auto_read_url_request(state, req),
    }
}

fn execute_auto_read_url_request(
    state: &AddonState,
    req: ReadUrlRequest,
) -> web_research::Result<web_research::ReadPageResult> {
    match execute_browser_read_url_request(state, req.clone()) {
        Ok(page) => Ok(page),
        Err(_) => web_research::reader::read_url(&req),
    }
}

fn execute_browser_read_url_request(
    state: &AddonState,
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
    state: &AddonState,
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
    let mut pages = Vec::new();
    let mut skipped = Vec::new();
    let target_pages = req.read_limit.clamp(1, 25);

    for result in search.results.iter() {
        if pages.len() >= target_pages {
            break;
        }
        match execute_read_url_request(
            state,
            ReadUrlRequest {
                url: result.url.clone(),
                max_chars: req.max_chars_per_page,
                mode: req.mode,
                user_id: req.user_id.clone(),
            },
        ) {
            Ok(page) if is_navigation_page(&page.text) => {
                // Read fine, carries nothing to read. A landing page returns its
                // own menu, and taking the first N results meant a research
                // finding held "Store Shop Mac iPad iPhone" - non-empty and
                // worthless, which reads as success. Skipping lets the next
                // candidate, usually the article the query was really about,
                // take its place.
                skipped.push(web_research::SkippedResult {
                    url: result.url.clone(),
                    reason: "navigation page, no readable content".to_string(),
                });
            }
            Ok(page) => pages.push(page),
            Err(e) => skipped.push(web_research::SkippedResult {
                url: result.url.clone(),
                reason: e.to_string(),
            }),
        }
    }

    Ok(web_research::WebResearchResponse::ReadSearchResults(
        web_research::ReadSearchResultsResponse {
            query: req.query,
            search,
            pages,
            skipped,
        },
    ))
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

fn find_remote_service_node(state: &AddonState, engine_id: &str) -> Option<String> {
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
