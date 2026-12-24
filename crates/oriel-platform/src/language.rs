/// The language of the user, such as `pt_BR.UTF-8` or `de-DE`. `None` where the system does not
/// say.
#[must_use]
pub fn language() -> Option<String> {
    // `ORIEL_LANG` is for trying out a translation.
    ["ORIEL_LANG", "LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|it| !it.is_empty())
}
