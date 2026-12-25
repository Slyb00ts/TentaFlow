// =============================================================================
// File: api/request_log/route.rs - what of an address is written down
//
// A path may carry a secret: the token of a callback or of a shared file. So a
// request is written with the pattern of the route that served it, and only the
// parameters named in `SHOWN` with their value. An address no route is known
// for leaves its first part. What stands after `?` is never written: keys and
// signatures travel there.
// =============================================================================

/// A parameter with its value in the log. Any other (`:token`, `:file`) is
/// written by its name.
const SHOWN: [&str; 8] = [
    ":addon",
    ":flow",
    ":instance",
    ":provider",
    ":schema",
    ":subject",
    ":topic",
    ":version",
];

/// The routes of the server. `*` at the end stands for all that is left.
const ROUTES: &[&str] = &[
    "/v1/chat/completions",
    "/v1/messages",
    "/v1/messages/count_tokens",
    "/v1/images/generations",
    "/v1/audio/speech",
    "/v1/audio/speech/stream",
    "/v1/audio/speech/flow-stream",
    "/v1/audio/transcriptions",
    "/v1/embeddings",
    "/v1/infer",
    "/v1/depth",
    "/v1/rerank",
    "/v1/ranking",
    "/v1/models",
    "/v1/health",
    "/v1/ready",
    "/v1/flows/:flow",
    "/v1/flows/:flow/openapi.json",
    "/v1/flows/:flow/soap",
    "/v1/flows/:flow/jobs",
    "/v1/flows/:flow/jobs/:job",
    "/v1/flows/:flow/jobs/:job/result",
    "/v1/callbacks/:token",
    "/v1/bus/topics/:topic/records",
    "/v1/bus/topics/:topic/commit",
    "/v1/bus/instances/:instance/topics/:topic/records",
    "/v1/bus/instances/:instance/topics/:topic/commit",
    "/v1/bus/instances/:instance/topics/:topic/schemas/:schema",
    "/v1/bus/instances/:instance/schemas/subjects",
    "/v1/bus/instances/:instance/schemas/subjects/:subject",
    "/v1/bus/instances/:instance/schemas/subjects/:subject/compatibility",
    "/v1/bus/instances/:instance/schemas/subjects/:subject/versions",
    "/v1/bus/instances/:instance/schemas/subjects/:subject/versions/:version",
    "/v1/bus/instances/:instance/schemas/subjects/:subject/versions/:version/id",
    "/v1/fhir/r4/schemas",
    "/v1/fhir/r4/schemas.zip",
    "/v1/fhir/r4/schemas/:schema",
    "/v1/metrics/zabbix",
    "/v1/metrics/zabbix/template",
    "/health",
    "/ready",
    "/openapi.json",
    "/docs",
    "/docs/scalar.js",
    "/ws/api",
    "/ws/metrics",
    "/api/sso/login/:provider",
    "/api/sso/callback",
    "/api/addons/:addon/oauth/login",
    "/api/addons/:addon/oauth/callback",
    "/oauth/addon/callback",
    "/core/frame/pickup",
    "/frames/:file*",
    "/recordings/:file*",
    "/legal/:file*",
    "/models/manifest/:file*",
    "/models/file/:file*",
    "/ml-studio/exports/:file*",
    "/ml-studio/share/:token/manifest",
    "/ml-studio/share/:token/archive",
    "/project-studio/exports/:file*",
    "/tentaquant/artifacts/:file*",
];

/// Longer than any name of the product; a longer one is cut.
const VALUE_MAX_CHARS: usize = 200;

#[derive(Debug, PartialEq, Eq)]
pub struct Route {
    /// The pattern (`/v1/bus/topics/:topic/records`).
    pub route: String,
    /// The pattern with the values that may be shown.
    pub path: String,
}

/// What the log says of a request; the one place that decides what of its path
/// is written. `None` for a file of the console itself.
pub fn written(method: &str, path: &str) -> Option<Route> {
    let parts: Vec<&str> = path.split('/').skip(1).collect();
    if let Some(route) = ROUTES.iter().find_map(|route| fit(route, &parts)) {
        return Some(route);
    }
    let first = parts.first().copied().unwrap_or("");
    let of_a_route = ROUTES
        .iter()
        .any(|route| route.split('/').nth(1) == Some(first));
    if matches!(method, "GET" | "HEAD") && !of_a_route {
        return None;
    }
    let first = format!("/{}", cut(first));
    Some(Route {
        route: first.clone(),
        path: first,
    })
}

fn fit(route: &str, parts: &[&str]) -> Option<Route> {
    let (names, rest) = match route.strip_suffix('*') {
        Some(names) => (names, true),
        None => (route, false),
    };
    let names: Vec<&str> = names.split('/').skip(1).collect();
    if parts.len() < names.len() || (!rest && parts.len() > names.len()) {
        return None;
    }
    let mut path = String::new();
    for (name, part) in names.iter().zip(parts) {
        path.push('/');
        if !name.starts_with(':') {
            if name != part {
                return None;
            }
            path.push_str(name);
        } else if part.is_empty() {
            return None;
        } else if SHOWN.contains(name) {
            path.push_str(&cut(part));
        } else {
            path.push_str(name);
        }
    }
    Some(Route {
        route: format!("/{}", names.join("/")),
        path,
    })
}

fn cut(value: &str) -> String {
    value.chars().take(VALUE_MAX_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(path: &str) -> String {
        written("GET", path).expect("a request to a route").path
    }

    #[test]
    fn a_secret_in_an_address_is_not_written() {
        assert_eq!(path("/v1/callbacks/SECRET"), "/v1/callbacks/:token");
        for address in [
            "/v1/callbacks/SECRET/more",
            "/v1/callbacks%2FSECRET",
            "/v1/new-route/SECRET",
            "/ml-studio/share/SECRET/manifest",
            "/ml-studio/share/SECRET",
            "/recordings/camera/SECRET.mp4",
            "/models/file/SECRET/part/1",
            "/tentaquant/artifacts/SECRET",
            "/api/unknown/SECRET",
        ] {
            let route = written("GET", address).unwrap();
            assert!(!format!("{route:?}").contains("SECRET"), "{route:?}");
        }
        let unknown = written("POST", "/upload/SECRET").unwrap();
        assert_eq!((&*unknown.route, &*unknown.path), ("/upload", "/upload"));
    }

    #[test]
    fn the_names_a_reader_looks_for_are_written() {
        let named = "/v1/bus/instances/main/topics/orders/records";
        assert_eq!(path(named), named);
        assert_eq!(
            written("POST", named).unwrap().route,
            "/v1/bus/instances/:instance/topics/:topic/records"
        );
        for service in ["/v1/flows/invoice-check", "/v1/flows/invoice-check/soap"] {
            assert_eq!(path(service), service);
        }
        // The console's own files are not requests to the API.
        for file in ["/", "/index.html", "/js/app.js"] {
            assert_eq!(written("GET", file), None);
        }
    }

    /// A route in the description of the API that is missing here would be
    /// written by its first part only.
    #[test]
    fn every_route_the_api_describes_is_known() {
        let spec = crate::api::openai::openapi::build_spec();
        for described in spec["paths"].as_object().unwrap().keys() {
            let address: Vec<&str> = described
                .split('/')
                .map(|part| if part.starts_with('{') { "x" } else { part })
                .collect();
            let written = written("GET", &address.join("/")).unwrap().route;
            let parts = |route: &str| route.split('/').count();
            assert_eq!(parts(&written), parts(described), "{described}");
        }
    }
}
