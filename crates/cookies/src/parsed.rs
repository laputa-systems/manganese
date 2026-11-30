use crate::status::{
    InclusionStatus, attribute_value_has_valid_char_set, attribute_value_has_valid_size, is_valid_cookie_name,
    is_valid_cookie_value, is_valid_name_value_pair, warning,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SameSite {
    Unspecified,
    None,
    Lax,
    Strict,
}

impl SameSite {
    pub const fn numeric(self) -> i32 {
        match self {
            Self::Unspecified => -1,
            Self::None => 0,
            Self::Lax => 1,
            Self::Strict => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    Low,
    Medium,
    High,
}

impl Priority {
    pub const fn numeric(self) -> i32 {
        match self {
            Self::Low => 0,
            Self::Medium => 1,
            Self::High => 2,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ParsedCookie {
    pairs: Vec<(String, String)>,
    path_index: usize,
    domain_index: usize,
    expires_index: usize,
    maxage_index: usize,
    secure_index: usize,
    httponly_index: usize,
    same_site_index: usize,
    priority_index: usize,
    partitioned_index: usize,
}

const PATH: &[u8] = b"path";
const DOMAIN: &[u8] = b"domain";
const EXPIRES: &[u8] = b"expires";
const MAX_AGE: &[u8] = b"max-age";
const SECURE: &[u8] = b"secure";
const HTTP_ONLY: &[u8] = b"httponly";
const SAME_SITE: &[u8] = b"samesite";
const PRIORITY: &[u8] = b"priority";
const PARTITIONED: &[u8] = b"partitioned";

const WHITESPACE: &[u8] = b" \t";
const TOKEN_SEPARATOR: &[u8] = b";=";

impl ParsedCookie {
    pub fn parse(line: &[u8], status: &mut InclusionStatus) -> Self {
        let mut cookie = Self {
            pairs: Vec::new(),
            path_index: 0,
            domain_index: 0,
            expires_index: 0,
            maxage_index: 0,
            secure_index: 0,
            httponly_index: 0,
            same_site_index: 0,
            priority_index: 0,
            partitioned_index: 0,
        };
        cookie.parse_token_value_pairs(line, status);
        if cookie.is_valid() {
            cookie.setup_attributes();
        }
        cookie
    }

    pub fn is_valid(&self) -> bool {
        !self.pairs.is_empty()
    }

    pub fn name(&self) -> String {
        self.pairs.first().map(|pair| pair.0.clone()).unwrap_or_default()
    }

    pub fn value(&self) -> String {
        self.pairs.first().map(|pair| pair.1.clone()).unwrap_or_default()
    }

    fn attribute(&self, index: usize) -> Option<&str> {
        if index == 0 { None } else { self.pairs.get(index).map(|pair| pair.1.as_str()) }
    }

    pub fn domain(&self) -> Option<&str> {
        self.attribute(self.domain_index)
    }

    pub fn path(&self) -> Option<&str> {
        self.attribute(self.path_index)
    }

    pub fn max_age(&self) -> Option<&str> {
        self.attribute(self.maxage_index)
    }

    pub fn expires(&self) -> Option<&str> {
        self.attribute(self.expires_index)
    }

    pub fn is_secure(&self) -> bool {
        self.secure_index != 0
    }

    pub fn is_http_only(&self) -> bool {
        self.httponly_index != 0
    }

    pub fn is_partitioned(&self) -> bool {
        self.partitioned_index != 0
    }

    pub fn same_site(&self) -> SameSite {
        match self.attribute(self.same_site_index) {
            Some(value) if value.eq_ignore_ascii_case("none") => SameSite::None,
            Some(value) if value.eq_ignore_ascii_case("lax") => SameSite::Lax,
            Some(value) if value.eq_ignore_ascii_case("strict") => SameSite::Strict,
            _ => SameSite::Unspecified,
        }
    }

    pub fn priority(&self) -> Priority {
        match self.attribute(self.priority_index) {
            Some(value) if value.eq_ignore_ascii_case("low") => Priority::Low,
            Some(value) if value.eq_ignore_ascii_case("high") => Priority::High,
            _ => Priority::Medium,
        }
    }

    fn setup_attributes(&mut self) {
        for index in 1..self.pairs.len() {
            match self.pairs[index].0.as_bytes() {
                PATH => self.path_index = index,
                DOMAIN => self.domain_index = index,
                EXPIRES => self.expires_index = index,
                MAX_AGE => self.maxage_index = index,
                SECURE => self.secure_index = index,
                HTTP_ONLY => self.httponly_index = index,
                SAME_SITE => self.same_site_index = index,
                PRIORITY => self.priority_index = index,
                PARTITIONED => self.partitioned_index = index,
                _ => {}
            }
        }
    }

    fn parse_token_value_pairs(&mut self, line: &[u8], status: &mut InclusionStatus) {
        let start = 0;
        let mut it = 0;
        let end = find_first_terminator(line);
        if end < line.len() {
            status.add_exclusion(crate::status::exclusion::DISALLOWED_CHARACTER);
            return;
        }
        if it == end {
            status.add_exclusion(crate::status::exclusion::NO_COOKIE_CONTENT);
            return;
        }
        let mut pair_num = 0usize;
        while it != end {
            let (mut name, mut value) = (Vec::new(), Vec::new());
            let parsed = parse_token(line, &mut it, end);
            let (token_start, token_end) = match parsed {
                Some(span) => span,
                None => {
                    if pair_num != 0 {
                        break;
                    }
                    (start, start)
                }
            };
            let mut had_separator = false;
            if it == end || line[it] != b'=' {
                if pair_num == 0 {
                    it = token_start;
                } else {
                    name.extend_from_slice(&line[token_start..token_end]);
                }
            } else {
                name.extend_from_slice(&line[token_start..token_end]);
                it += 1;
                had_separator = true;
            }
            let _ = had_separator;
            let (value_start, value_end) = parse_value(line, &mut it, end);
            value.extend_from_slice(&line[value_start..value_end]);
            let mut ignore_pair = false;
            if pair_num == 0 {
                if !is_valid_name_value_pair(&name, &value, status) {
                    self.pairs.clear();
                    break;
                }
            } else {
                name.make_ascii_lowercase();
                if !is_valid_cookie_name(&name) {
                    status.add_exclusion(crate::status::exclusion::DISALLOWED_CHARACTER);
                    self.pairs.clear();
                    break;
                }
                if !attribute_value_has_valid_char_set(&value) {
                    status.add_exclusion(crate::status::exclusion::DISALLOWED_CHARACTER);
                    self.pairs.clear();
                    break;
                }
                if !attribute_value_has_valid_size(&value) {
                    ignore_pair = true;
                    status.add_warning(warning::ATTRIBUTE_VALUE_EXCEEDS_MAX_SIZE);
                }
            }
            if !ignore_pair {
                self.pairs.push((String::from_utf8_lossy(&name).into_owned(), String::from_utf8_lossy(&value).into_owned()));
            }
            if it != end {
                it += 1;
            }
            pair_num += 1;
        }
    }
}

fn find_first_terminator(s: &[u8]) -> usize {
    s.iter().position(|byte| matches!(byte, b'\n' | b'\r' | 0)).unwrap_or(s.len())
}

fn seek_past(bytes: &[u8], it: &mut usize, end: usize, chars: &[u8]) {
    while *it != end && chars.contains(&bytes[*it]) {
        *it += 1;
    }
}

fn seek_to(bytes: &[u8], it: &mut usize, end: usize, chars: &[u8]) {
    while *it != end && !chars.contains(&bytes[*it]) {
        *it += 1;
    }
}

fn seek_to_char(bytes: &[u8], it: &mut usize, end: usize, ch: u8) {
    while *it != end && bytes[*it] != ch {
        *it += 1;
    }
}

fn seek_back_past(bytes: &[u8], it: &mut usize, start: usize, chars: &[u8]) {
    while *it != start && chars.contains(&bytes[*it]) {
        *it -= 1;
    }
}

fn parse_token(bytes: &[u8], it: &mut usize, end: usize) -> Option<(usize, usize)> {
    seek_past(bytes, it, end, WHITESPACE);
    if *it == end {
        return None;
    }
    let token_start = *it;
    seek_to(bytes, it, end, TOKEN_SEPARATOR);
    let token_real_end = *it;
    if *it != token_start {
        *it -= 1;
        seek_back_past(bytes, it, token_start, WHITESPACE);
        *it += 1;
    }
    let token_end = *it;
    *it = token_real_end;
    Some((token_start, token_end))
}

fn parse_value(bytes: &[u8], it: &mut usize, end: usize) -> (usize, usize) {
    seek_past(bytes, it, end, WHITESPACE);
    let value_start = *it;
    seek_to_char(bytes, it, end, b';');
    let mut value_end = *it;
    if value_end != value_start {
        value_end -= 1;
        seek_back_past(bytes, &mut value_end, value_start, WHITESPACE);
        value_end += 1;
    }
    (value_start, value_end)
}

pub fn parse_token_string(token: &[u8]) -> String {
    let end = find_first_terminator(token);
    let mut it = 0;
    match parse_token(token, &mut it, end) {
        Some((start, stop)) => String::from_utf8_lossy(&token[start..stop]).into_owned(),
        None => String::new(),
    }
}

pub fn valid_string_piece_for_value(value: &[u8]) -> &[u8] {
    let end = find_first_terminator(value);
    let mut it = 0;
    let (start, stop) = parse_value(value, &mut it, end);
    &value[start..stop]
}

pub fn is_valid_cookie_name_str(name: &str) -> bool {
    is_valid_cookie_name(name.as_bytes())
}

pub fn is_valid_cookie_value_str(value: &str) -> bool {
    is_valid_cookie_value(value.as_bytes())
}
