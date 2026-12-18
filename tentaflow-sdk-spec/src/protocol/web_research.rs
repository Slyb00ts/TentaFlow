// =============================================================================
// File: protocol/web_research.rs - `web_research_v1` host-function ABI payloads
// Purpose: the request union (search, read a URL, search and read the results)
// and the response of Core's public-web research service. The request carries
// one union `{0: op, 1..n: fields}`; the search provider is a union of its
// own. The response is one struct whose parts each operation fills.
// Example: `WebResearchInput::ReadUrl { url, max_chars: None, mode: None }`
// =============================================================================

use minicbor::decode::Error as DecodeError;
use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::protocol::wire_union::{count, UnionReader, UnionWriter};

wire_enum! {
    /// How a page is read: `Auto` tries the browser renderer and falls back
    /// to the static reader, `Browser` requires the renderer.
    pub enum WebReadMode {
        Auto = 0 => "auto",
        Static = 1 => "static",
        Browser = 2 => "browser",
    }
}

wire_enum! {
    /// Search providers Core can query.
    pub enum WebSearchProviderKind {
        Searxng = 0 => "searxng",
        Brave = 1 => "brave",
        Tavily = 2 => "tavily",
        Duckduckgo = 3 => "duckduckgo",
    }
}

wire_enum! {
    /// Age limit of search results.
    pub enum WebTimeRange {
        Day = 0 => "day",
        Week = 1 => "week",
        Month = 2 => "month",
        Year = 3 => "year",
    }
}

wire_enum! {
    /// Tavily search depth.
    pub enum TavilySearchDepth {
        Basic = 0 => "basic",
        Advanced = 1 => "advanced",
    }
}

/// An explicit search provider. Absent in a request, Core picks one: a local
/// SearXNG, then one in the mesh, then public DuckDuckGo.
#[derive(Debug, Clone, PartialEq)]
pub enum WebSearchProvider {
    Searxng {
        base_url: String,
    },
    Brave {
        endpoint: Option<String>,
        api_key: String,
    },
    Tavily {
        endpoint: Option<String>,
        api_key: String,
        search_depth: Option<TavilySearchDepth>,
    },
    Duckduckgo {
        endpoint: Option<String>,
    },
}

wire_union_meta! {
    WebSearchProvider => web_search_provider {
        Searxng = 0 => "searxng" {
            base_url = 1: "tstr",
        },
        Brave = 1 => "brave" {
            endpoint = 1: "Option<tstr>",
            api_key = 2: "tstr",
        },
        Tavily = 2 => "tavily" {
            endpoint = 1: "Option<tstr>",
            api_key = 2: "tstr",
            search_depth = 3: "Option<Enum<TavilySearchDepth>>",
        },
        Duckduckgo = 3 => "duckduckgo" {
            endpoint = 1: "Option<tstr>",
        },
    }
}

impl WebSearchProvider {
    pub fn kind(&self) -> WebSearchProviderKind {
        match self {
            Self::Searxng { .. } => WebSearchProviderKind::Searxng,
            Self::Brave { .. } => WebSearchProviderKind::Brave,
            Self::Tavily { .. } => WebSearchProviderKind::Tavily,
            Self::Duckduckgo { .. } => WebSearchProviderKind::Duckduckgo,
        }
    }
}

impl<C> Encode<C> for WebSearchProvider {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use web_search_provider as k;
        match self {
            Self::Searxng { base_url } => {
                let mut w = UnionWriter::new(e, k::Searxng, 1)?;
                w.field(k::Searxng::base_url, base_url, ctx)?;
                w.end()
            }
            Self::Brave { endpoint, api_key } => {
                let mut w = UnionWriter::new(e, k::Brave, count(1, &[endpoint.is_some()]))?;
                w.opt(k::Brave::endpoint, endpoint, ctx)?
                    .field(k::Brave::api_key, api_key, ctx)?;
                w.end()
            }
            Self::Tavily {
                endpoint,
                api_key,
                search_depth,
            } => {
                let n = count(1, &[endpoint.is_some(), search_depth.is_some()]);
                let mut w = UnionWriter::new(e, k::Tavily, n)?;
                w.opt(k::Tavily::endpoint, endpoint, ctx)?
                    .field(k::Tavily::api_key, api_key, ctx)?
                    .opt(k::Tavily::search_depth, search_depth, ctx)?;
                w.end()
            }
            Self::Duckduckgo { endpoint } => {
                let mut w = UnionWriter::new(e, k::Duckduckgo, count(0, &[endpoint.is_some()]))?;
                w.opt(k::Duckduckgo::endpoint, endpoint, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for WebSearchProvider {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use web_search_provider as k;
        let (mut r, disc) = UnionReader::begin(d, "WebSearchProvider")?;
        let v = match disc {
            k::Searxng => Self::Searxng {
                base_url: r.req(k::Searxng::base_url, "base_url", ctx)?,
            },
            k::Brave => Self::Brave {
                endpoint: r.opt(k::Brave::endpoint, ctx)?,
                api_key: r.req(k::Brave::api_key, "api_key", ctx)?,
            },
            k::Tavily => Self::Tavily {
                endpoint: r.opt(k::Tavily::endpoint, ctx)?,
                api_key: r.req(k::Tavily::api_key, "api_key", ctx)?,
                search_depth: r.opt(k::Tavily::search_depth, ctx)?,
            },
            k::Duckduckgo => Self::Duckduckgo {
                endpoint: r.opt(k::Duckduckgo::endpoint, ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

/// Input of `web_research_v1`. Absent limits take Core's defaults (10 search
/// results, 5 pages read, 30 000 characters per page); absent `mode` is
/// `Auto`. `ReadSearchResults` reads every one of `search_limit` candidates and
/// returns the `read_limit` pages a reranker scores best against `question`
/// (absent: `query`), best first; without a reachable reranker they keep
/// search rank order.
#[derive(Debug, Clone, PartialEq)]
pub enum WebResearchInput {
    Search {
        query: String,
        limit: Option<u32>,
        provider: Option<WebSearchProvider>,
        language: Option<String>,
        time_range: Option<WebTimeRange>,
    },
    ReadUrl {
        url: String,
        max_chars: Option<u32>,
        mode: Option<WebReadMode>,
    },
    ReadSearchResults {
        query: String,
        search_limit: Option<u32>,
        read_limit: Option<u32>,
        max_chars_per_page: Option<u32>,
        provider: Option<WebSearchProvider>,
        mode: Option<WebReadMode>,
        question: Option<String>,
    },
}

wire_union_meta! {
    WebResearchInput => web_research_input {
        Search = 0 => "search" {
            query = 1: "tstr",
            limit = 2: "Option<u32>",
            provider = 3: "Option<Inline<WebSearchProvider>>",
            language = 4: "Option<tstr>",
            time_range = 5: "Option<Enum<WebTimeRange>>",
        },
        ReadUrl = 1 => "read_url" {
            url = 1: "tstr",
            max_chars = 2: "Option<u32>",
            mode = 3: "Option<Enum<WebReadMode>>",
        },
        ReadSearchResults = 2 => "read_search_results" {
            query = 1: "tstr",
            search_limit = 2: "Option<u32>",
            read_limit = 3: "Option<u32>",
            max_chars_per_page = 4: "Option<u32>",
            provider = 5: "Option<Inline<WebSearchProvider>>",
            mode = 6: "Option<Enum<WebReadMode>>",
            question = 7: "Option<tstr>",
        },
    }
}

impl<C> Encode<C> for WebResearchInput {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use web_research_input as k;
        match self {
            Self::Search {
                query,
                limit,
                provider,
                language,
                time_range,
            } => {
                use k::Search as f;
                let n = count(
                    1,
                    &[
                        limit.is_some(),
                        provider.is_some(),
                        language.is_some(),
                        time_range.is_some(),
                    ],
                );
                let mut w = UnionWriter::new(e, k::Search, n)?;
                w.field(f::query, query, ctx)?
                    .opt(f::limit, limit, ctx)?
                    .opt(f::provider, provider, ctx)?
                    .opt(f::language, language, ctx)?
                    .opt(f::time_range, time_range, ctx)?;
                w.end()
            }
            Self::ReadUrl {
                url,
                max_chars,
                mode,
            } => {
                use k::ReadUrl as f;
                let n = count(1, &[max_chars.is_some(), mode.is_some()]);
                let mut w = UnionWriter::new(e, k::ReadUrl, n)?;
                w.field(f::url, url, ctx)?
                    .opt(f::max_chars, max_chars, ctx)?
                    .opt(f::mode, mode, ctx)?;
                w.end()
            }
            Self::ReadSearchResults {
                query,
                search_limit,
                read_limit,
                max_chars_per_page,
                provider,
                mode,
                question,
            } => {
                use k::ReadSearchResults as f;
                let n = count(
                    1,
                    &[
                        search_limit.is_some(),
                        read_limit.is_some(),
                        max_chars_per_page.is_some(),
                        provider.is_some(),
                        mode.is_some(),
                        question.is_some(),
                    ],
                );
                let mut w = UnionWriter::new(e, k::ReadSearchResults, n)?;
                w.field(f::query, query, ctx)?
                    .opt(f::search_limit, search_limit, ctx)?
                    .opt(f::read_limit, read_limit, ctx)?
                    .opt(f::max_chars_per_page, max_chars_per_page, ctx)?
                    .opt(f::provider, provider, ctx)?
                    .opt(f::mode, mode, ctx)?
                    .opt(f::question, question, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for WebResearchInput {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use web_research_input as k;
        let (mut r, disc) = UnionReader::begin(d, "WebResearchInput")?;
        let v = match disc {
            k::Search => {
                use k::Search as f;
                Self::Search {
                    query: r.req(f::query, "query", ctx)?,
                    limit: r.opt(f::limit, ctx)?,
                    provider: r.opt(f::provider, ctx)?,
                    language: r.opt(f::language, ctx)?,
                    time_range: r.opt(f::time_range, ctx)?,
                }
            }
            k::ReadUrl => {
                use k::ReadUrl as f;
                Self::ReadUrl {
                    url: r.req(f::url, "url", ctx)?,
                    max_chars: r.opt(f::max_chars, ctx)?,
                    mode: r.opt(f::mode, ctx)?,
                }
            }
            k::ReadSearchResults => {
                use k::ReadSearchResults as f;
                Self::ReadSearchResults {
                    query: r.req(f::query, "query", ctx)?,
                    search_limit: r.opt(f::search_limit, ctx)?,
                    read_limit: r.opt(f::read_limit, ctx)?,
                    max_chars_per_page: r.opt(f::max_chars_per_page, ctx)?,
                    provider: r.opt(f::provider, ctx)?,
                    mode: r.opt(f::mode, ctx)?,
                    question: r.opt(f::question, ctx)?,
                }
            }
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

/// One search hit. `source` is what the provider names as its origin (the
/// engine behind a SearXNG hit), free text.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct WebSearchHit {
    #[n(0)]
    pub title: String,
    #[n(1)]
    pub url: String,
    #[n(2)]
    pub snippet: String,
    #[n(3)]
    pub source: String,
    #[n(4)]
    pub rank: u32,
}

/// Results of one search.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct WebSearchResults {
    #[n(0)]
    pub query: String,
    #[n(1)]
    pub provider: WebSearchProviderKind,
    #[n(2)]
    pub results: Vec<WebSearchHit>,
}

/// One page read. `method` names the extractor that produced `text`
/// (`readability`, `browser-renderer+readability`, ...), a diagnostic.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct WebPage {
    #[n(0)]
    pub url: String,
    #[n(1)]
    pub final_url: String,
    #[n(2)]
    pub title: String,
    #[n(3)]
    pub text: String,
    #[n(4)]
    pub excerpt: String,
    #[n(5)]
    pub status: u16,
    #[n(6)]
    pub content_type: String,
    #[n(7)]
    pub fetched_at: i64,
    #[n(8)]
    pub method: String,
    #[n(9)]
    pub char_count: u64,
    #[n(10)]
    pub word_count: u64,
    #[n(11)]
    pub quality_score: f32,
    #[n(12)]
    pub truncated: bool,
}

/// A search result that was not read, and why (for a person).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct WebSkippedResult {
    #[n(0)]
    pub url: String,
    #[n(1)]
    pub reason: String,
}

/// Output of `web_research_v1`. `Search` fills `search`, `ReadUrl` one entry
/// of `pages`, `ReadSearchResults` all three; a failed operation fills only
/// `error` (text for a person).
#[derive(Debug, Clone, Default, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct WebResearchOutput {
    #[n(0)]
    pub search: Option<WebSearchResults>,
    #[n(1)]
    pub pages: Vec<WebPage>,
    #[n(2)]
    pub skipped: Vec<WebSkippedResult>,
    #[n(3)]
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hand-written union codec: every optional field present and absent
    /// round-trips, and the bytes pass the canonical check.
    #[test]
    fn request_unions_round_trip_canonically() {
        let requests = [
            WebResearchInput::Search {
                query: "q".into(),
                limit: Some(5),
                provider: Some(WebSearchProvider::Tavily {
                    endpoint: None,
                    api_key: "k".into(),
                    search_depth: Some(TavilySearchDepth::Advanced),
                }),
                language: Some("pl".into()),
                time_range: Some(WebTimeRange::Week),
            },
            WebResearchInput::ReadUrl {
                url: "https://example.com".into(),
                max_chars: None,
                mode: Some(WebReadMode::Static),
            },
            WebResearchInput::ReadSearchResults {
                query: "q".into(),
                search_limit: None,
                read_limit: Some(2),
                max_chars_per_page: None,
                provider: Some(WebSearchProvider::Duckduckgo { endpoint: None }),
                mode: None,
                question: Some("q?".into()),
            },
        ];
        for request in requests {
            let bytes = minicbor::to_vec(&request).expect("encode");
            crate::validate_canonical(&bytes).expect("canonical");
            let back: WebResearchInput = minicbor::decode(&bytes).expect("decode");
            assert_eq!(back, request);
        }
    }
}
