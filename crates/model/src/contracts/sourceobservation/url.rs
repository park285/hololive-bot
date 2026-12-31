use std::borrow::Cow;
use std::net::Ipv6Addr;

use percent_encoding::{AsciiSet, percent_decode_str, percent_encode};

use super::error::{Checked, reject};
use super::text::validate_identifier;
use crate::PATH_SEGMENT;

const MAX_URL_BYTES: usize = 2048;

const HOST_ESCAPE_SET: &AsciiSet = &PATH_SEGMENT
    .remove(b'!')
    .remove(b'$')
    .remove(b'&')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')')
    .remove(b'*')
    .remove(b'+')
    .remove(b',')
    .remove(b';')
    .remove(b'=')
    .remove(b':')
    .remove(b'[')
    .remove(b']')
    .remove(b'<')
    .remove(b'>')
    .remove(b'"');

const PATH_ESCAPE_SET: &AsciiSet = &PATH_SEGMENT
    .remove(b'$')
    .remove(b'&')
    .remove(b'+')
    .remove(b',')
    .remove(b'/')
    .remove(b':')
    .remove(b';')
    .remove(b'=')
    .remove(b'@');

const FRAGMENT_ESCAPE_SET: &AsciiSet = &PATH_ESCAPE_SET
    .remove(b'?')
    .remove(b'!')
    .remove(b'(')
    .remove(b')')
    .remove(b'*');

pub(super) fn validate_https_url(name: &str, value: &str) -> Checked<()> {
    validate_identifier(name, value, MAX_URL_BYTES)?;
    match split(value) {
        Err(()) => reject(format!("{name} is invalid")),
        Ok(Some(url)) if !url.userinfo && !url.hostname.is_empty() => Ok(()),
        Ok(_) => reject(format!(
            "{name} must be an absolute HTTPS URL without user information"
        )),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HttpsUrl<'a> {
    host: &'a str,
    hostname: &'a str,
    path: &'a str,
    query: Option<&'a str>,
    fragment: Option<&'a str>,
    userinfo: bool,
}

impl<'a> HttpsUrl<'a> {
    pub fn parse(value: &'a str) -> Option<Self> {
        split(value)
            .ok()
            .flatten()
            .filter(|url| !url.hostname.is_empty())
    }

    pub const fn hostname(&self) -> &'a str {
        self.hostname
    }

    pub fn path(&self) -> String {
        percent_decode_str(self.path)
            .decode_utf8_lossy()
            .into_owned()
    }

    pub const fn query(&self) -> Option<&'a str> {
        self.query
    }

    fn canonical(&self) -> String {
        let mut out = String::from("https://");
        push_encoded(&mut out, self.host, HOST_ESCAPE_SET);
        if valid_encoded(self.path, path_byte) {
            out.push_str(self.path);
        } else {
            push_encoded(&mut out, self.path, PATH_ESCAPE_SET);
        }
        if let Some(query) = self.query {
            out.push('?');
            out.push_str(query);
        }
        if let Some(fragment) = self.fragment.filter(|fragment| !fragment.is_empty()) {
            out.push('#');
            if valid_encoded(fragment, fragment_byte) {
                out.push_str(fragment);
            } else {
                push_encoded(&mut out, fragment, FRAGMENT_ESCAPE_SET);
            }
        }
        out
    }
}

pub fn normalize_https_url(value: &str) -> Option<String> {
    let url = HttpsUrl::parse(value.trim()).filter(|url| !url.userinfo)?;
    let canonical = url.canonical();
    validate_https_url("URL", &canonical)
        .ok()
        .map(|()| canonical)
}

fn split(value: &str) -> Result<Option<HttpsUrl<'_>>, ()> {
    let (reference, fragment) = value
        .split_once('#')
        .map_or((value, None), |(reference, fragment)| {
            (reference, Some(fragment))
        });
    escapes(fragment.unwrap_or_default(), Mode::Other)?;
    Ok(parse(reference)?.map(|url| HttpsUrl { fragment, ..url }))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Host,
    Zone,
    Other,
}

fn parse(reference: &str) -> Result<Option<HttpsUrl<'_>>, ()> {
    if reference.bytes().any(|byte| byte < 0x20 || byte == 0x7f) || reference.starts_with(':') {
        return Err(());
    }
    let Some(rest) = reference
        .get(..6)
        .filter(|scheme| scheme.eq_ignore_ascii_case("https:"))
        .map(|_| &reference[6..])
    else {
        return Ok(None);
    };
    let (rest, query) = rest
        .split_once('?')
        .map_or((rest, None), |(rest, query)| (rest, Some(query)));
    let Some(authority) = rest.strip_prefix("//") else {
        if rest.starts_with('/') {
            escapes(rest, Mode::Other)?;
        }
        return Ok(None);
    };
    let (authority, path) = authority
        .find('/')
        .map_or((authority, ""), |slash| authority.split_at(slash));
    let userinfo = authority.contains('@');
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let hostname = parse_host(host)?;
    escapes(path, Mode::Other)?;
    Ok(Some(HttpsUrl {
        host,
        hostname,
        path,
        query,
        fragment: None,
        userinfo,
    }))
}

fn parse_host(host: &str) -> Result<&str, ()> {
    match host.rfind('[') {
        Some(0) => parse_literal(host),
        Some(_) => Err(()),
        None => {
            let (hostname, port) = host
                .find(':')
                .map_or((host, ""), |colon| host.split_at(colon));
            if !valid_port(port) {
                return Err(());
            }
            escapes(hostname, Mode::Host)?;
            Ok(hostname)
        }
    }
}

fn parse_literal(host: &str) -> Result<&str, ()> {
    let close = host.rfind(']').ok_or(())?;
    let port = &host[close + 1..];
    if !valid_port(port) {
        return Err(());
    }
    let literal = &host[1..close];
    let (address, zone) = literal
        .find("%25")
        .map_or((literal, None), |at| (&literal[..at], Some(&literal[at..])));
    escapes(address, Mode::Host)?;
    let address = percent_decode_str(address).decode_utf8_lossy();
    if let Some(zone) = zone {
        escapes(zone, Mode::Zone)?;
        if zone.len() == 3 {
            return Err(());
        }
    }
    address.parse::<Ipv6Addr>().map_err(|_| ())?;
    Ok(literal)
}

fn valid_port(port: &str) -> bool {
    port.is_empty()
        || port
            .strip_prefix(':')
            .is_some_and(|digits| digits.bytes().all(|byte| byte.is_ascii_digit()))
}

fn escapes(text: &str, mode: Mode) -> Result<(), ()> {
    let bytes = text.as_bytes();
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%' {
            let value = escaped(bytes, index).ok_or(())?;
            if !escape_allowed(&bytes[index..index + 3], value, mode) {
                return Err(());
            }
            index += 3;
        } else {
            if mode != Mode::Other && byte < 0x80 && !host_byte(byte) {
                return Err(());
            }
            index += 1;
        }
    }
    Ok(())
}

fn escaped(bytes: &[u8], index: usize) -> Option<u8> {
    let high = char::from(*bytes.get(index + 1)?).to_digit(16)?;
    let low = char::from(*bytes.get(index + 2)?).to_digit(16)?;
    u8::try_from(high << 4 | low).ok()
}

fn escape_allowed(sequence: &[u8], value: u8, mode: Mode) -> bool {
    match mode {
        Mode::Host => value >= 0x80 || sequence == b"%25",
        Mode::Zone => sequence == b"%25" || value == b' ' || (value < 0x80 && host_byte(value)),
        Mode::Other => true,
    }
}

const fn host_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'_'
                | b'.'
                | b'~'
                | b'!'
                | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'['
                | b']'
                | b'<'
                | b'>'
                | b'"'
        )
}

fn push_encoded(out: &mut String, text: &str, set: &'static AsciiSet) {
    let decoded: Cow<'_, [u8]> = percent_decode_str(text).into();
    out.extend(percent_encode(&decoded, set));
}

fn valid_encoded(text: &str, keep: fn(u8) -> bool) -> bool {
    text.bytes().all(|byte| byte == b'%' || keep(byte))
}

const fn unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~')
}

const fn sub_delimiter(byte: u8) -> bool {
    matches!(
        byte,
        b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'=' | b':' | b'@'
    )
}

const fn path_byte(byte: u8) -> bool {
    unreserved(byte) || sub_delimiter(byte) || matches!(byte, b'[' | b']' | b'/')
}

const fn fragment_byte(byte: u8) -> bool {
    path_byte(byte) || byte == b'?'
}
