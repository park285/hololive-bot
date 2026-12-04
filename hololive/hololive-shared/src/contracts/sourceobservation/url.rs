use std::net::Ipv6Addr;

use super::error::{Checked, reject};
use super::text::validate_identifier;

pub(super) fn validate_https_url(name: &str, value: &str) -> Checked<()> {
    validate_identifier(name, value, 2048)?;
    let (reference, fragment) = value.split_once('#').unwrap_or((value, ""));
    let parsed =
        parse(reference).and_then(|authority| escapes(fragment, Mode::Other).map(|()| authority));
    match parsed {
        Err(()) => reject(format!("{name} is invalid")),
        Ok(None) => reject(format!(
            "{name} must be an absolute HTTPS URL without user information"
        )),
        Ok(Some(())) => Ok(()),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Host,
    Zone,
    Other,
}

fn parse(reference: &str) -> Result<Option<()>, ()> {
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
    let rest = rest.split_once('?').map_or(rest, |(rest, _)| rest);
    let Some(authority) = rest.strip_prefix("//") else {
        if rest.starts_with('/') {
            escapes(rest, Mode::Other)?;
        }
        return Ok(None);
    };
    let (authority, path) = authority
        .find('/')
        .map_or((authority, ""), |slash| authority.split_at(slash));
    let user = authority.contains('@');
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let hostname = parse_host(host)?;
    escapes(path, Mode::Other)?;
    Ok((!user && !hostname.is_empty()).then_some(()))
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
    let address = unescape(address);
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

fn unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if let Some(value) = escaped(bytes, index).filter(|_| byte == b'%') {
            out.push(value);
            index += 3;
        } else {
            out.push(byte);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
