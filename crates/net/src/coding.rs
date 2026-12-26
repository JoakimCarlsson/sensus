//! Undoing the compression of bodies.

use crate::{Error, Headers};

/// The value of `Accept-Encoding` that fits [`decode_body`].
pub const ACCEPT_ENCODING: &str = "gzip, deflate, br, zstd";

/// Undoes the codings that `Content-Encoding` names, the last one first.
/// Unknown codings leave the body as it is.
///
/// # Errors
///
/// Fails when the body is broken or would be larger than `limit`.
pub fn decode_body(headers: &Headers, body: Vec<u8>, limit: usize) -> Result<Vec<u8>, Error> {
    let Some(codings) = headers.joined("content-encoding") else {
        return Ok(body);
    };
    let mut body = body;
    for coding in codings.rsplit(',') {
        if body.is_empty() {
            break;
        }
        let decoded = match coding.trim().to_ascii_lowercase().as_str() {
            "gzip" | "x-gzip" => compress::gunzip(&body, limit),
            "deflate" => compress::unzlib(&body, limit),
            "br" => compress::brotli(&body, limit),
            "zstd" => compress::zstd(&body, limit),
            _ => continue,
        };
        body = decoded.map_err(|error| match error {
            compress::Error::TooLarge => Error::Protocol("body too large"),
            _ => Error::Protocol("bad content encoding"),
        })?;
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::decode_body;
    use crate::Headers;

    #[test]
    fn codings_are_undone_from_the_last() {
        let text = b"some text, some text, some text".to_vec();
        let body = compress::gzip(&compress::zlib(&text));
        let headers = Headers::from_iter([("Content-Encoding", "deflate, GZIP")]);
        assert_eq!(decode_body(&headers, body.clone(), 1000), Ok(text));
        assert!(decode_body(&headers, body, 10).is_err());
        let plain = decode_body(&Headers::default(), b"x".to_vec(), 10);
        assert_eq!(plain, Ok(b"x".to_vec()));
    }
}
