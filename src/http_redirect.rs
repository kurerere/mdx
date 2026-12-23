#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RedirectError<E> {
    TooManyRedirects { max_redirects: usize },
    MissingLocation { status: u16 },
    InvalidRedirectUrl(String),
    Caller(E),
}

impl RedirectError<String> {
    pub(crate) fn into_message(self, context: &str) -> String {
        match self {
            Self::TooManyRedirects { max_redirects } => {
                format!("Too many redirects while fetching {context} (max {max_redirects})")
            }
            Self::MissingLocation { status } => {
                format!("Redirect ({status}) missing Location header")
            }
            Self::InvalidRedirectUrl(msg) | Self::Caller(msg) => msg,
        }
    }
}

pub(crate) fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

pub(crate) fn normalize_url_path(path: &str) -> String {
    let trailing_slash = path.ends_with('/') || path.ends_with("/.") || path.ends_with("/..");
    let mut segments: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    let mut normalized = format!("/{}", segments.join("/"));
    if trailing_slash && !normalized.ends_with('/') {
        normalized.push('/');
    }
    normalized
}

pub(crate) fn resolve_redirect_url(
    current_url: &str,
    location: &str,
    url_context: &str,
) -> Result<String, String> {
    let raw_location = location.trim();
    let without_fragment = raw_location
        .split_once('#')
        .map_or(raw_location, |(before, _)| before)
        .trim();
    if without_fragment.is_empty() {
        return Err("Redirect response has empty Location header".to_owned());
    }

    let current_trimmed = current_url.trim();
    let current_without_fragment = current_trimmed
        .split_once('#')
        .map_or(current_trimmed, |(before, _)| before);
    let current_uri: ureq::http::Uri = current_without_fragment
        .parse::<ureq::http::Uri>()
        .map_err(|e| format!("Invalid current {url_context} URL `{current_url}`: {e}"))?;
    let current_scheme = current_uri
        .scheme_str()
        .ok_or_else(|| format!("Current {url_context} URL missing scheme `{current_url}`"))?;
    let current_authority = current_uri
        .authority()
        .ok_or_else(|| format!("Current {url_context} URL missing authority `{current_url}`"))?;

    if let Some(rest) = without_fragment.strip_prefix("//") {
        return Ok(format!("{current_scheme}://{rest}"));
    }

    if let Ok(parsed) = without_fragment.parse::<ureq::http::Uri>()
        && parsed.scheme().is_some()
    {
        return Ok(without_fragment.to_owned());
    }

    if without_fragment.starts_with('/') {
        return Ok(format!(
            "{current_scheme}://{current_authority}{without_fragment}"
        ));
    }

    if without_fragment.starts_with('?') {
        return Ok(format!(
            "{current_scheme}://{current_authority}{}{without_fragment}",
            current_uri.path()
        ));
    }

    let (rel_path, rel_query) = match without_fragment.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (without_fragment, None),
    };
    let current_path = current_uri.path();
    let base_dir = match current_path.rfind('/') {
        Some(idx) => &current_path[..=idx],
        None => "/",
    };
    let merged = normalize_url_path(&format!("{base_dir}{rel_path}"));
    match rel_query {
        Some(q) => Ok(format!(
            "{current_scheme}://{current_authority}{merged}?{q}"
        )),
        None => Ok(format!("{current_scheme}://{current_authority}{merged}")),
    }
}

pub(crate) fn extract_redirect_location(
    status: u16,
    response: &ureq::http::Response<ureq::Body>,
) -> Result<Option<String>, String> {
    if !is_redirect_status(status) {
        return Ok(None);
    }
    match response.headers().get("location") {
        Some(val) => {
            let s = val
                .to_str()
                .map_err(|e| format!("Invalid Location header encoding: {e}"))?;
            Ok(Some(s.to_owned()))
        }
        None => Ok(None),
    }
}

pub(crate) fn follow_validated_redirects_with<T, E>(
    initial_url: &str,
    max_redirects: usize,
    url_context: &str,
    mut validate_url: impl FnMut(&str) -> Result<(), E>,
    mut send: impl FnMut(&str) -> Result<(u16, Option<String>, T), E>,
) -> Result<T, RedirectError<E>> {
    let mut current_url = initial_url.trim().to_owned();
    validate_url(&current_url).map_err(RedirectError::Caller)?;

    for hop in 0..=max_redirects {
        let (status, location, payload) = send(&current_url).map_err(RedirectError::Caller)?;
        if !is_redirect_status(status) {
            return Ok(payload);
        }
        if hop == max_redirects {
            return Err(RedirectError::TooManyRedirects { max_redirects });
        }
        let location = location.ok_or(RedirectError::MissingLocation { status })?;
        let next_url = resolve_redirect_url(&current_url, &location, url_context)
            .map_err(RedirectError::InvalidRedirectUrl)?;
        validate_url(&next_url).map_err(RedirectError::Caller)?;
        current_url = next_url;
    }

    Err(RedirectError::TooManyRedirects { max_redirects })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_response(status: u16, location: Option<&[u8]>) -> ureq::http::Response<ureq::Body> {
        let mut builder = ureq::http::Response::builder().status(status);
        if let Some(loc) = location {
            builder = builder.header("location", loc);
        }
        builder
            .body(ureq::Body::builder().data(b"".as_slice()))
            .expect("build test response")
    }

    #[test]
    fn is_redirect_status_matches_only_supported_redirect_codes() {
        for status in [301, 302, 303, 307, 308] {
            assert!(
                is_redirect_status(status),
                "expected {status} to be treated as redirect"
            );
        }
        for status in [200, 204, 300, 304, 400, 404, 500] {
            assert!(
                !is_redirect_status(status),
                "expected {status} not to be treated as redirect"
            );
        }
    }

    #[test]
    fn normalize_url_path_resolves_dot_segments_and_trailing_slashes() {
        assert_eq!(normalize_url_path("/a/b/../c"), "/a/c");
        assert_eq!(normalize_url_path("/a/./b/.."), "/a/");
        assert_eq!(normalize_url_path("/a/b/."), "/a/b/");
        assert_eq!(normalize_url_path("/a/b/"), "/a/b/");
        assert_eq!(normalize_url_path("/../../x"), "/x");
        assert_eq!(normalize_url_path("/"), "/");
    }

    #[test]
    fn resolve_redirect_url_strips_fragments_and_handles_all_location_forms() {
        // 1. Absolute URL with fragment on both current_url and location.
        assert_eq!(
            resolve_redirect_url(
                "https://example.com/dir/page.png#cur-frag",
                "https://cdn.example.com/asset.png?v=1#loc-frag",
                "image",
            )
            .unwrap(),
            "https://cdn.example.com/asset.png?v=1"
        );

        // 2. Protocol-relative location.
        assert_eq!(
            resolve_redirect_url(
                "https://example.com/dir/page.png#cur-frag",
                "//cdn.example.com/asset.png#frag",
                "image",
            )
            .unwrap(),
            "https://cdn.example.com/asset.png"
        );

        // 3. Root-relative location.
        assert_eq!(
            resolve_redirect_url(
                "https://example.com/dir/page.png#cur-frag",
                "/assets/final.png#frag",
                "image",
            )
            .unwrap(),
            "https://example.com/assets/final.png"
        );

        // 4. Query-only location strips fragment from current_url before using its path.
        assert_eq!(
            resolve_redirect_url(
                "https://example.com/dir/page.png#cur-frag",
                "?token=abc#frag",
                "image",
            )
            .unwrap(),
            "https://example.com/dir/page.png?token=abc"
        );

        // 5. Relative path location with dot segments and query, stripping fragment from current_url.
        assert_eq!(
            resolve_redirect_url(
                "https://example.com/a/b/start.png#cur-frag",
                "../c/end.png?size=2#frag",
                "image",
            )
            .unwrap(),
            "https://example.com/a/c/end.png?size=2"
        );
    }

    #[test]
    fn resolve_redirect_url_rejects_empty_and_invalid_inputs() {
        assert!(resolve_redirect_url("https://example.com/a", "   ", "update").is_err());
        assert!(resolve_redirect_url("https://example.com/a", "#only-frag", "update").is_err());
        let missing_scheme = resolve_redirect_url("/relative/only", "/next", "image").unwrap_err();
        assert!(
            missing_scheme.contains("image"),
            "error should include url_context, got: {missing_scheme}"
        );
    }

    #[test]
    fn extract_redirect_location_handles_valid_missing_invalid_and_non_redirect() {
        let valid = empty_response(302, Some(b"https://example.com/next"));
        assert_eq!(
            extract_redirect_location(302, &valid).unwrap(),
            Some("https://example.com/next".to_owned())
        );

        let missing = empty_response(307, None);
        assert_eq!(extract_redirect_location(307, &missing).unwrap(), None);

        let invalid_utf8 = empty_response(301, Some(b"https://example.com/\xff"));
        assert!(extract_redirect_location(301, &invalid_utf8).is_err());

        // Non-redirect status ignores even invalid Location headers.
        let non_redirect = empty_response(200, Some(b"https://example.com/\xff"));
        assert_eq!(extract_redirect_location(200, &non_redirect).unwrap(), None);
    }

    #[test]
    fn follow_validated_redirects_enforces_exact_max_redirects_including_zero() {
        // max_redirects == 0: rejects redirect on hop 0 without reading Location or validating next target.
        let mut validated = Vec::new();
        let mut sent = 0usize;
        let res: Result<&str, RedirectError<String>> = follow_validated_redirects_with(
            "https://example.com/start",
            0,
            "image",
            |url| {
                validated.push(url.to_owned());
                Ok(())
            },
            |_url| {
                sent += 1;
                // Deliberately pass None for Location to prove hop == max_redirects short-circuits first.
                Ok((302, None, "redirect"))
            },
        );
        assert_eq!(
            res,
            Err(RedirectError::TooManyRedirects { max_redirects: 0 })
        );
        assert_eq!(sent, 1);
        assert_eq!(validated, vec!["https://example.com/start"]);

        // Exact max_redirects == 2: allows 2 redirects (3 requests total) and succeeds on hop 2.
        let mut seen = Vec::new();
        let res: Result<&str, RedirectError<String>> = follow_validated_redirects_with(
            "https://example.com/0",
            2,
            "update",
            |_| Ok(()),
            |url| {
                seen.push(url.to_owned());
                match seen.len() {
                    1 => Ok((302, Some("/1".to_owned()), "")),
                    2 => Ok((307, Some("/2".to_owned()), "")),
                    _ => Ok((200, None, "done")),
                }
            },
        );
        assert_eq!(res, Ok("done"));
        assert_eq!(
            seen,
            vec![
                "https://example.com/0",
                "https://example.com/1",
                "https://example.com/2",
            ]
        );

        // Exceeding max_redirects == 2 stops on hop 2 without resolving or validating the 3rd Location.
        let mut validated_count = 0usize;
        let mut send_count = 0usize;
        let res: Result<&str, RedirectError<String>> = follow_validated_redirects_with(
            "https://example.com/0",
            2,
            "update",
            |_| {
                validated_count += 1;
                Ok(())
            },
            |_| {
                send_count += 1;
                // Invalid Location on the final hop must not be parsed because cap is checked first.
                let loc = if send_count <= 2 {
                    Some(format!("/{send_count}"))
                } else {
                    Some("   ".to_owned())
                };
                Ok((302, loc, ""))
            },
        );
        assert_eq!(
            res,
            Err(RedirectError::TooManyRedirects { max_redirects: 2 })
        );
        assert_eq!(send_count, 3);
        assert_eq!(validated_count, 3);
    }

    #[test]
    fn follow_validated_redirects_reports_missing_and_invalid_location_headers() {
        let missing: Result<&str, RedirectError<String>> = follow_validated_redirects_with(
            "https://example.com/start",
            3,
            "image",
            |_| Ok(()),
            |_| Ok((302, None, "")),
        );
        assert_eq!(missing, Err(RedirectError::MissingLocation { status: 302 }));

        let invalid: Result<&str, RedirectError<String>> = follow_validated_redirects_with(
            "https://example.com/start",
            3,
            "image",
            |_| Ok(()),
            |_| Ok((302, Some("  #frag-only ".to_owned()), "")),
        );
        assert!(matches!(invalid, Err(RedirectError::InvalidRedirectUrl(_))));
    }
}
