use url::{Host, Url};

use crate::ServiceError;

/// The origin of the server that the user typed. Without a scheme, it is `https`.
pub fn parse_server_url(typed: &str) -> Result<String, ServiceError> {
    let typed = typed.trim();
    let url = if typed.contains("://") {
        Url::parse(typed)
    } else {
        Url::parse(&format!("https://{typed}"))
    }
    .map_err(|_| ServiceError::InvalidServer)?;
    let has_more = !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some();
    // The interface is at the root. Ignoring the rest would send requests to somewhere unexpected.
    if has_more || !matches!(url.scheme(), "https" | "http") {
        return Err(ServiceError::InvalidServer);
    }
    let is_loopback = match url.host().ok_or(ServiceError::InvalidServer)? {
        Host::Domain(name) => name == "localhost",
        Host::Ipv4(address) => address.is_loopback(),
        Host::Ipv6(address) => address.is_loopback(),
    };
    if url.scheme() == "http" && !is_loopback {
        return Err(ServiceError::InsecureServer);
    }
    Ok(url.origin().ascii_serialization())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_people_type() {
        for (typed, origin) in [
            (" vault.example.com ", "https://vault.example.com"),
            ("https://vault.example.com/", "https://vault.example.com"),
            ("vault.example.com:8443", "https://vault.example.com:8443"),
            ("http://localhost:8443", "http://localhost:8443"),
            ("http://127.0.0.1:8443", "http://127.0.0.1:8443"),
        ] {
            assert_eq!(parse_server_url(typed).as_deref(), Ok(origin), "{typed}");
        }
    }

    #[test]
    fn refuses_everything_else() {
        for typed in [
            "",
            "ftp://vault.example.com",
            "vault.example.com/app",
            "https://user@vault.example.com",
            "https://vault.example.com/?a",
        ] {
            assert_eq!(
                parse_server_url(typed),
                Err(ServiceError::InvalidServer),
                "{typed}"
            );
        }
        for typed in [
            "http://vault.example.com",
            "http://localhost.example.com",
            "http://10.0.0.1",
        ] {
            assert_eq!(
                parse_server_url(typed),
                Err(ServiceError::InsecureServer),
                "{typed}"
            );
        }
    }
}
