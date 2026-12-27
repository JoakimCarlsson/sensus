//! What certificates of servers say.

/// What clients are told about a certificate.
#[derive(Debug, Default, PartialEq)]
pub struct Certificate {
    /// The name it is for.
    pub subject: String,
    /// The name of who made it.
    pub issuer: String,
    /// The hosts it is for.
    pub names: Vec<String>,
    /// When it starts to be valid, in seconds since 1970.
    pub from: f64,
    /// When it stops.
    pub to: f64,
}

/// Reads the next element of DER. Returns its tag and content, and the rest.
fn element(bytes: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = bytes.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (length, rest) = if first < 0x80 {
        (usize::from(first), rest)
    } else {
        let count = usize::from(first & 0x7f);
        let digits = rest.get(..count).filter(|_| count <= 4)?;
        let length = digits
            .iter()
            .fold(0, |sum, digit| sum << 8 | usize::from(*digit));
        (length, &rest[count..])
    };
    Some((tag, rest.get(..length)?, &rest[length..]))
}

/// Returns the elements one after another.
fn elements(mut bytes: &[u8]) -> Vec<(u8, &[u8])> {
    let mut found = Vec::new();
    while let Some((tag, content, rest)) = element(bytes) {
        found.push((tag, content));
        bytes = rest;
    }
    found
}

/// Returns the common name in a name, or its organization.
fn name_in(bytes: &[u8]) -> String {
    let find = |wanted: &[u8]| {
        elements(bytes).into_iter().find_map(|(_, set)| {
            let (_, pair, _) = element(set)?;
            let parts = elements(pair);
            let (kind, value) = (parts.first()?.1, parts.get(1)?.1);
            (kind == wanted).then(|| String::from_utf8_lossy(value).into_owned())
        })
    };
    find(&[0x55, 4, 3])
        .or_else(|| find(&[0x55, 4, 10]))
        .unwrap_or_default()
}

/// Returns the seconds since 1970 a time stands for.
fn time_in(tag: u8, bytes: &[u8]) -> f64 {
    let digits: Vec<i64> = bytes
        .iter()
        .filter(|byte| byte.is_ascii_digit())
        .map(|byte| i64::from(byte - b'0'))
        .collect();
    let two = |at: usize| match digits.get(at..at + 2) {
        Some(pair) => pair[0] * 10 + pair[1],
        None => 0,
    };
    let (year, at) = match tag {
        0x17 if two(0) >= 50 => (1900 + two(0), 2),
        0x17 => (2000 + two(0), 2),
        _ => (two(0) * 100 + two(2), 4),
    };
    let (month, day) = (two(at), two(at + 2));
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let of_era = shifted.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let of_era = of_era * 365 + of_era / 4 - of_era / 100 + of_year;
    let days = era * 146_097 + of_era - 719_468;
    let seconds = two(at + 4) * 3600 + two(at + 6) * 60 + two(at + 8);
    (days * 86_400 + seconds) as f64
}

/// Reads a certificate.
pub fn read(bytes: &[u8]) -> Option<Certificate> {
    let (_, whole, _) = element(bytes)?;
    let (_, body, _) = element(whole)?;
    let mut parts = elements(body);
    if parts.first()?.0 == 0xa0 {
        parts.remove(0);
    }
    let issuer = name_in(parts.get(2)?.1);
    let times = elements(parts.get(3)?.1);
    let subject = name_in(parts.get(4)?.1);
    let mut names = Vec::new();
    let more = parts.iter().find(|(tag, _)| *tag == 0xa3);
    let more = more.and_then(|(_, content)| element(content));
    for (_, extension) in more.map_or_else(Vec::new, |(_, list, _)| elements(list)) {
        let fields = elements(extension);
        let is_names = fields
            .first()
            .is_some_and(|(_, kind)| *kind == [0x55, 29, 17]);
        let value = fields.last().filter(|_| is_names);
        let list = value.and_then(|(_, value)| element(value));
        for (tag, name) in list.map_or_else(Vec::new, |(_, list, _)| elements(list)) {
            match (tag, name) {
                (0x82, name) => names.push(String::from_utf8_lossy(name).into_owned()),
                (0x87, [a, b, c, d]) => names.push(format!("{a}.{b}.{c}.{d}")),
                _ => {}
            }
        }
    }
    let time = |at: usize| times.get(at).map_or(0.0, |(tag, time)| time_in(*tag, time));
    Some(Certificate {
        subject,
        issuer,
        names,
        from: time(0),
        to: time(1),
    })
}
