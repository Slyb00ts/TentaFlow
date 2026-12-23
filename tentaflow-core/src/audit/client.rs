// =============================================================================
// File: audit/client.rs - the address the current request came from
//
// Set once at the edge (the HTTP front door, the console socket) and read by
// every audit writer, so an entry names the address without each handler having
// to be handed it. It is the socket's peer; a forwarded header is not trusted.
// Work moved to another task has no address unless it is started through `spawn`
// here; work for a blocking thread takes it along through `carry`.
// =============================================================================

tokio::task_local! {
    static CLIENT_IP: String;
}

/// Runs `future` as work done for a request from `ip`.
pub async fn with_ip<F: std::future::Future>(ip: String, future: F) -> F::Output {
    CLIENT_IP.scope(ip, future).await
}

/// The address of the request being served; `None` for the node's own work.
pub fn ip() -> Option<String> {
    CLIENT_IP
        .try_with(String::clone)
        .ok()
        .filter(|ip| !ip.is_empty())
}

/// `work` for another thread, which keeps the address it was handed over with.
pub fn carry<R>(work: impl FnOnce() -> R) -> impl FnOnce() -> R {
    let ip = ip();
    move || match ip {
        Some(ip) => CLIENT_IP.sync_scope(ip, work),
        None => work(),
    }
}

/// `tokio::spawn` of a task that keeps the address of the request it answers.
pub fn spawn<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    tokio::spawn(with_ip(ip().unwrap_or_default(), future))
}

/// The address without its port, as entries carry it.
pub fn host_of(peer: &str) -> String {
    match peer.parse::<std::net::SocketAddr>() {
        Ok(addr) => addr.ip().to_canonical().to_string(),
        Err(_) => peer.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_address_reaches_what_the_request_runs_and_nothing_else() {
        assert_eq!(ip(), None);
        with_ip("10.0.0.7".into(), async {
            assert_eq!(ip().as_deref(), Some("10.0.0.7"));
            let moved = tokio::task::spawn_blocking(carry(ip)).await.unwrap();
            assert_eq!(moved.as_deref(), Some("10.0.0.7"));
            let answered = spawn(async { ip() }).await.unwrap();
            assert_eq!(answered.as_deref(), Some("10.0.0.7"));
        })
        .await;
        assert_eq!(ip(), None);
        assert_eq!(spawn(async { ip() }).await.unwrap(), None);
    }

    #[test]
    fn the_port_is_left_out_and_a_mapped_address_is_shown_as_the_person_knows_it() {
        assert_eq!(host_of("10.0.0.7:4711"), "10.0.0.7");
        assert_eq!(host_of("[::ffff:10.0.0.7]:4711"), "10.0.0.7");
        assert_eq!(host_of("[fe80::1]:4711"), "fe80::1");
    }
}
