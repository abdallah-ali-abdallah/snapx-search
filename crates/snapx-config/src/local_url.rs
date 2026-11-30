/// Only literal private network addresses are accepted, preventing DNS rebinding and proxy leakage.
pub fn local_url(endpoint: &str) -> anyhow::Result<url::Url> {
    let mut url = url::Url::parse(endpoint).map_err(|_| anyhow::anyhow!("invalid local AI endpoint"))?;
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some()
        || url.query().is_some() || url.fragment().is_some() {
        return Err(anyhow::anyhow!("invalid local AI endpoint"));
    }
    if url.host_str() == Some("localhost") { url.set_host(Some("127.0.0.1")).map_err(|_| anyhow::anyhow!("invalid endpoint"))?; }
    let allowed = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local()
            || matches!(ip.to_ipv4_mapped(), Some(v4) if v4.is_loopback() || v4.is_private() || v4.is_link_local()),
        _ => false,
    };
    if !allowed { return Err(anyhow::anyhow!("AI endpoint must use localhost or a private IP address")); }
    Ok(url)
}

pub fn local_chat_url(endpoint: &str) -> anyhow::Result<String> {
    let mut url = local_url(endpoint)?;
    let path = url.path().trim_end_matches('/').to_owned();
    if !path.ends_with("/chat/completions") {
        url.set_path(&format!("{}/{}chat/completions", path, if path.ends_with("/v1") { "" } else { "v1/" }));
    }
    Ok(url.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_addresses_only() {
        for url in ["http://localhost:8080", "http://127.0.0.1", "http://192.168.1.3", "http://[::1]", "http://[fd00::1]"] { assert!(local_url(url).is_ok(), "{url}"); }
        for url in ["http://example.com", "http://8.8.8.8", "http://localhost.example.com", "http://user@localhost", "http://[::ffff:8.8.8.8]"] { assert!(local_url(url).is_err(), "{url}"); }
        assert_eq!(local_chat_url("http://localhost:8080/v1").unwrap(), "http://127.0.0.1:8080/v1/chat/completions");
    }
}
