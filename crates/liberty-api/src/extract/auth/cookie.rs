//! One unambiguous cookie value across all Cookie header fields.

use http::{HeaderMap, StatusCode, header::COOKIE};

pub(crate) fn cookie<'a>(
    headers: &'a HeaderMap,
    name: &str,
) -> Result<Option<&'a str>, StatusCode> {
    let mut found = None;
    for header in headers.get_all(COOKIE) {
        let raw = header.to_str().map_err(|error| {
            tracing::debug!(%error,"non-text cookie header");
            StatusCode::BAD_REQUEST
        })?;
        for pair in raw.split(';') {
            if let Some((key, value)) = pair.trim().split_once('=')
                && key == name
                && found.replace(value).is_some()
            {
                return Err(StatusCode::BAD_REQUEST);
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_ambiguous_values_even_across_header_fields() {
        let mut headers = HeaderMap::new();
        headers.append(COOKIE, "other=ok; id=one=two".parse().unwrap());
        assert_eq!(cookie(&headers, "id"), Ok(Some("one=two")));
        assert_eq!(cookie(&headers, "missing"), Ok(None));
        headers.append(COOKIE, "id=other".parse().unwrap());
        assert_eq!(cookie(&headers, "id"), Err(StatusCode::BAD_REQUEST));
    }
}
