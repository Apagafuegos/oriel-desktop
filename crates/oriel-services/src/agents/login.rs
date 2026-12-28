//! What a login is to an agent: a secret, and the websites where it belongs.

use oriel_bridge::plain;
use oriel_domain::models::{ItemData, UriMatchRule, VaultItem};
use oriel_domain::uri::parse_uri;
use zeroize::Zeroizing;

use super::{AgentLogin, LoginFacts, site};

impl AgentLogin {
    /// `None` for what no request to a website can use.
    pub(crate) fn of(item_id: &str, item: &VaultItem) -> Option<Self> {
        let own = |it: &str| Zeroizing::new(it.to_owned());
        let filled = |it: &&str| !it.is_empty();
        let (username, secret, service, hosts) = match &item.data {
            ItemData::Login(login) => {
                let places = login.uris.iter().filter(|it| {
                    // These two say nothing about a single website.
                    let rule = it.match_rule.as_ref();
                    !matches!(
                        rule,
                        Some(UriMatchRule::Never | UriMatchRule::Regex | UriMatchRule::Other(_))
                    )
                });
                (
                    login.username.as_deref().filter(filled).map(own),
                    login.password.as_ref()?.expose(),
                    None,
                    hosts(places.map(|it| it.uri.as_str())),
                )
            }
            ItemData::ApiKey(key) => {
                let id = key.key.as_ref().map(|it| it.expose()).filter(filled);
                let secret = key.secret.as_ref().map(|it| it.expose()).filter(filled);
                // Without a second part, the first one is the secret.
                let (username, secret) = match secret {
                    Some(secret) => (id.map(own), secret),
                    None => (None, id?),
                };
                let places = key.bound_domains.iter().chain(&key.endpoint);
                (
                    username,
                    secret,
                    key.service.as_ref().map(|it| plain(it, 60)),
                    hosts(places.map(String::as_str)),
                )
            }
            _ => return None,
        };
        if secret.is_empty() || hosts.is_empty() {
            return None;
        }
        Some(Self {
            facts: LoginFacts {
                item_id: item_id.to_owned(),
                name: plain(&item.name, 100),
                service: service.filter(|it| !it.is_empty()),
                hosts,
                needs_password: item.reprompt,
            },
            username,
            secret: own(secret),
        })
    }
}

/// Every website once, in the order of the user.
fn hosts<'a>(places: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut hosts = Vec::new();
    for place in places {
        let Some(uri) = parse_uri(place) else {
            continue;
        };
        let is_web = matches!(uri.scheme.as_deref(), None | Some("http" | "https"));
        // A star would look like more than it is.
        let host = uri.host.filter(|it| is_web && !it.contains('*'));
        let Some(host) = host else { continue };
        let port = match (uri.port, uri.scheme.as_deref()) {
            // What is not encrypted gets no secret, so only the encrypted website can be meant.
            (Some(80) | None, _) => 443,
            (Some(port), _) => port,
        };
        let host = site(&host, port);
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    hosts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(json: serde_json::Value) -> VaultItem {
        let mut item = serde_json::json!({
            "schema_version": 1, "item_version": 1, "created_at": 1, "updated_at": 2,
            "name": "Name",
        });
        item.as_object_mut()
            .unwrap()
            .extend(json.as_object().unwrap().clone());
        VaultItem::from_json(item.to_string().as_bytes()).unwrap()
    }

    #[test]
    fn the_websites_of_a_login() {
        let websites = [
            ("https://github.com/login", "github.com"),
            ("http://GitHub.com", "github.com"),
            ("git.example.com:8443/x", "git.example.com:8443"),
            ("androidapp://com.github.android", ""),
            ("ssh://git.example.com", ""),
            ("https://*.example.com", ""),
            ("", ""),
        ];
        for (uri, host) in websites {
            let all = hosts([uri].into_iter());
            assert_eq!(all.first().map_or("", String::as_str), host, "{uri}");
        }
    }

    #[test]
    fn a_key_with_two_parts_and_one_with_a_single_one() {
        let data = |json| serde_json::json!({ "data": { "api_key": json } });
        let one = item(data(serde_json::json!({
            "key": "ghp_1", "bound_domains": ["api.github.com"],
        })));
        let one = AgentLogin::of("1", &one).unwrap();
        assert_eq!((one.secret.as_str(), one.username), ("ghp_1", None));
        let two = item(data(serde_json::json!({
            "key": "AKIA", "secret": "hush", "endpoint": "https://s3.example.com",
        })));
        let two = AgentLogin::of("2", &two).unwrap();
        assert_eq!(two.secret.as_str(), "hush");
        assert_eq!(two.username.unwrap().as_str(), "AKIA");
        // Its secret belongs nowhere.
        let none = item(data(serde_json::json!({ "key": "ghp_1" })));
        assert!(AgentLogin::of("3", &none).is_none());
    }
}
