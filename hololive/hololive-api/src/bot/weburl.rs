type User = (Vec<u8>, Option<Vec<u8>>);

struct Authority {
    user: Option<User>,
    host: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Path,
    PathSegment,
    Host,
    Zone,
    UserPassword,
    QueryComponent,
    Fragment,
}

pub(super) struct Url<'a> {
    pub(super) scheme: String,
    user: Option<User>,
    host: Vec<u8>,
    path: Vec<u8>,
    raw_path: &'a str,
    pub(super) query: Option<&'a str>,
}

pub(super) fn path_segment(text: &str) -> String {
    escape(text.as_bytes(), Mode::PathSegment)
}

const fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

const fn host_literal(byte: u8) -> bool {
    matches!(
        byte,
        b'!' | b'$'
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

const fn reserved_escapes(byte: u8, mode: Mode) -> bool {
    match mode {
        Mode::Path => byte == b'?',
        Mode::PathSegment => matches!(byte, b'/' | b';' | b',' | b'?'),
        Mode::UserPassword => matches!(byte, b'@' | b'/' | b'?' | b':'),
        Mode::Host | Mode::Zone | Mode::QueryComponent => true,
        Mode::Fragment => false,
    }
}

const fn should_escape(byte: u8, mode: Mode) -> bool {
    if byte.is_ascii_alphanumeric()
        || (matches!(mode, Mode::Host | Mode::Zone) && host_literal(byte))
    {
        return false;
    }
    match byte {
        b'-' | b'_' | b'.' | b'~' => false,
        b'$' | b'&' | b'+' | b',' | b'/' | b':' | b';' | b'=' | b'?' | b'@' => {
            reserved_escapes(byte, mode)
        }
        b'!' | b'(' | b')' | b'*' => !matches!(mode, Mode::Fragment),
        _ => true,
    }
}

fn escape(bytes: &[u8], mode: Mode) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len());
    for &byte in bytes {
        if should_escape(byte, mode) {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 15)]));
        } else {
            out.push(char::from(byte));
        }
    }
    out
}

fn percent(bytes: &[u8], mode: Mode) -> Option<u8> {
    let high = hex_value(*bytes.get(1)?)?;
    let value = high << 4 | hex_value(*bytes.get(2)?)?;
    let escaped = &bytes[..3] != b"%25";
    let host_invalid = mode == Mode::Host && high < 8 && escaped;
    let zone_invalid =
        mode == Mode::Zone && escaped && value != b' ' && should_escape(value, Mode::Host);
    (!host_invalid && !zone_invalid).then_some(value)
}

fn literal(byte: u8, mode: Mode) -> Option<u8> {
    if matches!(mode, Mode::Host | Mode::Zone) && byte < 0x80 && should_escape(byte, mode) {
        return None;
    }
    Some(if byte == b'+' && mode == Mode::QueryComponent {
        b' '
    } else {
        byte
    })
}

fn unescape(text: &str, mode: Mode) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%' {
            out.push(percent(&bytes[index..], mode)?);
            index += 3;
        } else {
            out.push(literal(byte, mode)?);
            index += 1;
        }
    }
    Some(out)
}

fn valid_encoded(text: &str) -> bool {
    text.bytes().all(|byte| {
        matches!(
            byte,
            b'!' | b'$'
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
                | b'@'
                | b'['
                | b']'
                | b'%'
        ) || !should_escape(byte, Mode::Path)
    })
}

fn valid_userinfo(text: &str) -> bool {
    text.chars()
        .all(|ch| ch.is_ascii_alphanumeric() || "-._:~!$&'()*+,;=%@".contains(ch))
}

fn valid_optional_port(port: &str) -> bool {
    port.is_empty()
        || port
            .strip_prefix(':')
            .is_some_and(|digits| digits.bytes().all(|byte| byte.is_ascii_digit()))
}

fn parse_host(host: &str) -> Option<Vec<u8>> {
    if host.starts_with('[') {
        let close = host.rfind(']')?;
        if !valid_optional_port(&host[close + 1..]) {
            return None;
        }
        if let Some(zone) = host[..close].find("%25") {
            let mut out = unescape(&host[..zone], Mode::Host)?;
            out.extend(unescape(&host[zone..close], Mode::Zone)?);
            out.extend(unescape(&host[close..], Mode::Host)?);
            return Some(out);
        }
    } else if let Some(colon) = host.rfind(':')
        && !valid_optional_port(&host[colon..])
    {
        return None;
    }
    unescape(host, Mode::Host)
}

fn parse_authority(authority: &str) -> Option<Authority> {
    let Some(at) = authority.rfind('@') else {
        return Some(Authority {
            user: None,
            host: parse_host(authority)?,
        });
    };
    let host = parse_host(&authority[at + 1..])?;
    let userinfo = &authority[..at];
    if !valid_userinfo(userinfo) {
        return None;
    }
    let user = match userinfo.split_once(':') {
        Some((name, password)) => (
            unescape(name, Mode::UserPassword)?,
            Some(unescape(password, Mode::UserPassword)?),
        ),
        None => (unescape(userinfo, Mode::UserPassword)?, None),
    };
    Some(Authority {
        user: Some(user),
        host,
    })
}

fn split_scheme(raw: &str) -> Option<(&str, &str)> {
    for (index, byte) in raw.bytes().enumerate() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' => {}
            b'0'..=b'9' | b'+' | b'-' | b'.' if index > 0 => {}
            b':' if index > 0 => return Some((&raw[..index], &raw[index + 1..])),
            _ => return None,
        }
    }
    None
}

pub(super) fn parse(raw: &str) -> Option<Url<'_>> {
    let (raw, fragment) = raw.split_once('#').unwrap_or((raw, ""));
    let url = parse_request_uri(raw)?;
    unescape(fragment, Mode::Fragment)?;
    Some(url)
}

pub(super) fn parse_request_uri(raw: &str) -> Option<Url<'_>> {
    if raw.bytes().any(|byte| byte < 0x20 || byte == 0x7f) {
        return None;
    }
    let (scheme, rest) = split_scheme(raw)?;
    let (rest, query) = if rest.ends_with('?') && rest.matches('?').count() == 1 {
        (&rest[..rest.len() - 1], Some(""))
    } else {
        rest.split_once('?')
            .map_or((rest, None), |(rest, query)| (rest, Some(query)))
    };
    let authority_and_path = rest.strip_prefix("//")?;
    let (authority, raw_path) = authority_and_path
        .find('/')
        .map_or((authority_and_path, ""), |slash| {
            authority_and_path.split_at(slash)
        });
    let Authority { user, host } = parse_authority(authority)?;
    let path = unescape(raw_path, Mode::Path)?;
    Some(Url {
        scheme: scheme.to_ascii_lowercase(),
        user,
        host,
        path,
        raw_path,
        query,
    })
}

impl Url<'_> {
    pub(super) const fn has_host(&self) -> bool {
        !self.host.is_empty()
    }

    pub(super) fn hostname(&self) -> String {
        let host = String::from_utf8_lossy(&self.host);
        let host = match host.rfind(':') {
            Some(colon) if valid_optional_port(&host[colon..]) => &host[..colon],
            _ => &host,
        };
        host.strip_prefix('[')
            .and_then(|inner| inner.strip_suffix(']'))
            .unwrap_or(host)
            .to_owned()
    }

    pub(super) fn path(&self) -> String {
        String::from_utf8_lossy(&self.path).into_owned()
    }

    fn escaped_path(&self) -> String {
        if valid_encoded(self.raw_path)
            && unescape(self.raw_path, Mode::Path).is_some_and(|path| path == self.path)
        {
            return self.raw_path.to_owned();
        }
        escape(&self.path, Mode::Path)
    }

    pub(super) fn string(&self) -> String {
        let mut out = format!("{}://", self.scheme);
        if let Some((name, password)) = &self.user {
            out.push_str(&escape(name, Mode::UserPassword));
            if let Some(password) = password {
                out.push(':');
                out.push_str(&escape(password, Mode::UserPassword));
            }
            out.push('@');
        }
        out.push_str(&escape(&self.host, Mode::Host));
        let path = self.escaped_path();
        if !path.is_empty() && !path.starts_with('/') {
            out.push('/');
        }
        out.push_str(&path);
        if let Some(query) = self.query {
            out.push('?');
            out.push_str(query);
        }
        out
    }
}

pub(super) fn query_value(query: &str, key: &str) -> Option<String> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty() && !pair.contains(';'))
        .find_map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let name = unescape(name, Mode::QueryComponent)?;
            let value = unescape(value, Mode::QueryComponent)?;
            (name == key.as_bytes()).then(|| String::from_utf8_lossy(&value).into_owned())
        })
}
