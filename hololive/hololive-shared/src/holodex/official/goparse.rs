use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Url<'a> {
    pub scheme: String,
    pub userinfo: bool,
    pub hostname: &'a str,
    pub path: Vec<u8>,
    pub query: &'a str,
}

fn hex(byte: u8) -> Option<u8> {
    char::from(byte)
        .to_digit(16)
        .and_then(|digit| u8::try_from(digit).ok())
}

fn unescape(text: &str, plus_is_space: bool) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'%' => {
                let high = hex(*bytes.get(index + 1)?)?;
                let low = hex(*bytes.get(index + 2)?)?;
                decoded.push(high << 4 | low);
                index += 3;
            }
            b'+' if plus_is_space => {
                decoded.push(b' ');
                index += 1;
            }
            _ => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    Some(decoded)
}

fn scheme(text: &str) -> Option<(&str, &str)> {
    for (index, character) in text.char_indices() {
        match character {
            'a'..='z' | 'A'..='Z' => {}
            '0'..='9' | '+' | '-' | '.' if index > 0 => {}
            ':' if index > 0 => return Some((&text[..index], &text[index + 1..])),
            ':' => return None,
            _ => return Some(("", text)),
        }
    }
    Some(("", text))
}

const fn host_byte(byte: u8) -> bool {
    byte >= 0x80
        || byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'.'
                | b'_'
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
                | b'%'
        )
}

fn valid_port(port: &str) -> bool {
    port.strip_prefix(':')
        .is_some_and(|digits| digits.bytes().all(|byte| byte.is_ascii_digit()))
}

fn hostname(host: &str) -> Option<&str> {
    if !host.bytes().all(host_byte) {
        return None;
    }
    unescape(host, false)?;
    if let Some(bracketed) = host.strip_prefix('[') {
        let (inside, port) = bracketed.split_once(']')?;
        return (port.is_empty() || valid_port(port)).then_some(inside);
    }
    match host.rfind(':') {
        Some(colon) if valid_port(&host[colon..]) => Some(&host[..colon]),
        Some(_) => None,
        None => Some(host),
    }
}

struct Authority<'a> {
    userinfo: bool,
    hostname: &'a str,
    path: &'a str,
}

fn authority(rest: &str) -> Option<Authority<'_>> {
    let Some(after) = rest.strip_prefix("//") else {
        return Some(Authority {
            userinfo: false,
            hostname: "",
            path: rest,
        });
    };
    let (authority, path) = after
        .find('/')
        .map_or((after, ""), |slash| after.split_at(slash));
    let (userinfo, host) = authority.rfind('@').map_or((None, authority), |at| {
        (Some(&authority[..at]), &authority[at + 1..])
    });
    if let Some(userinfo) = userinfo {
        unescape(userinfo, false)?;
    }
    Some(Authority {
        userinfo: userinfo.is_some(),
        hostname: hostname(host)?,
        path,
    })
}

pub(super) fn parse(raw: &str) -> Option<Url<'_>> {
    if raw.bytes().any(|byte| byte < 0x20 || byte == 0x7f) {
        return None;
    }
    let (rest, fragment) = raw.split_once('#').unwrap_or((raw, ""));
    unescape(fragment, false)?;
    let (scheme, rest) = scheme(rest)?;
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    let scheme = scheme.to_ascii_lowercase();
    if !scheme.is_empty() && !rest.starts_with('/') {
        return Some(Url {
            scheme,
            query,
            ..Url::default()
        });
    }
    let parts = if scheme.is_empty() && !rest.starts_with("//") {
        Authority {
            userinfo: false,
            hostname: "",
            path: rest,
        }
    } else {
        authority(rest)?
    };
    Some(Url {
        scheme,
        userinfo: parts.userinfo,
        hostname: parts.hostname,
        path: unescape(parts.path, false)?,
        query,
    })
}

pub(super) fn query_value(query: &str, key: &str) -> Option<String> {
    query
        .split('&')
        .filter(|segment| !segment.is_empty() && !segment.contains(';'))
        .find_map(|segment| {
            let (name, value) = segment.split_once('=').unwrap_or((segment, ""));
            let name = unescape(name, true)?;
            let value = unescape(value, true)?;
            (name == key.as_bytes()).then(|| String::from_utf8_lossy(&value).into_owned())
        })
}

struct Digits<'a>(&'a [u8]);

impl Digits<'_> {
    fn fixed(&mut self, count: usize) -> Option<u32> {
        let (head, tail) = self.0.split_at_checked(count)?;
        let value = head.iter().try_fold(0_u32, |value, &byte| {
            byte.is_ascii_digit()
                .then(|| value * 10 + u32::from(byte - b'0'))
        })?;
        self.0 = tail;
        Some(value)
    }

    fn hour(&mut self) -> Option<u32> {
        let two = self.0.get(1).is_some_and(u8::is_ascii_digit);
        self.fixed(if two { 2 } else { 1 })
    }

    fn literal(&mut self, byte: u8) -> Option<()> {
        let (&first, tail) = self.0.split_first()?;
        (first == byte).then(|| self.0 = tail)
    }

    fn spaces(&mut self) -> Option<()> {
        self.literal(b' ')?;
        while self.literal(b' ').is_some() {}
        Some(())
    }

    fn fraction(&mut self) -> Option<u32> {
        let Some((&mark, tail)) = self.0.split_first() else {
            return Some(0);
        };
        if !matches!(mark, b'.' | b',') || !tail.first().is_some_and(u8::is_ascii_digit) {
            return None;
        }
        let count = tail.iter().take_while(|byte| byte.is_ascii_digit()).count();
        let (digits, rest) = tail.split_at(count);
        self.0 = rest;
        let nanos = digits
            .iter()
            .chain(std::iter::repeat(&b'0'))
            .take(9)
            .fold(0, |value, &byte| value * 10 + u32::from(byte - b'0'));
        Some(nanos)
    }
}

fn date(digits: &mut Digits<'_>) -> Option<Date> {
    let year = i32::try_from(digits.fixed(4)?).ok()?;
    digits.literal(b'/')?;
    let month = Month::try_from(u8::try_from(digits.fixed(2)?).ok()?).ok()?;
    digits.literal(b'/')?;
    let day = u8::try_from(digits.fixed(2)?).ok()?;
    Date::from_calendar_date(year, month, day).ok()
}

fn clock(digits: &mut Digits<'_>) -> Option<Time> {
    let hour = u8::try_from(digits.hour()?).ok()?;
    digits.literal(b':')?;
    let minute = u8::try_from(digits.fixed(2)?).ok()?;
    digits.literal(b':')?;
    let second = u8::try_from(digits.fixed(2)?).ok()?;
    let nanos = digits.fraction()?;
    Time::from_hms_nano(hour, minute, second, nanos).ok()
}

pub(super) fn jst(text: &str) -> Option<OffsetDateTime> {
    let mut digits = Digits(text.trim().as_bytes());
    let date = date(&mut digits)?;
    digits.spaces()?;
    let time = clock(&mut digits)?;
    if !digits.0.is_empty() {
        return None;
    }
    let offset = UtcOffset::from_hms(9, 0, 0).ok()?;
    Some(PrimitiveDateTime::new(date, time).assume_offset(offset))
}
