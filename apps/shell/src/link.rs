//! Links into Bremen. Only `bremen://task/<id>` exists, and it only opens
//! that task; links never create tasks or send messages. Anything else is
//! ignored.
use tauri::Url;

/// The task a link opens, or None for any other link.
pub fn task(url: &Url) -> Option<i64> {
    if url.scheme() != "bremen"
        || !url
            .host_str()
            .is_some_and(|host| host.eq_ignore_ascii_case("task"))
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let id = url.path().strip_prefix('/')?;
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    id.parse().ok().filter(|id: &i64| *id > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(link: &str) -> Option<i64> {
        task(&Url::parse(link).ok()?)
    }

    #[test]
    fn opens_only_a_task_by_its_number() {
        assert_eq!(parse("bremen://task/42"), Some(42));
        assert_eq!(parse("BREMEN://TASK/7"), Some(7));
        for link in [
            "bremen://task/",
            "bremen://task/0",
            "bremen://task/-1",
            "bremen://task/+1",
            "bremen://task/4x",
            "bremen://task/42/",
            "bremen://task/42/messages",
            "bremen://task/42?send=hi",
            "bremen://task/42#top",
            "bremen://task:80/42",
            "bremen://me@task/42",
            "bremen://task/99999999999999999999",
            "bremen://new/42",
            "bremen:task/42",
            "https://task/42",
        ] {
            assert_eq!(parse(link), None, "{link}");
        }
    }
}
