//! Privacy gate mirroring the v0.60 digest-based scanner.

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::path::Path;
use std::process::Command;

const BLOCKED_DOMAIN_SHA256: &[&str] = &[
    "005fcd6e226ad21ad733fca316a0f8a94cb19a33f328bfbd3bde022e6037f5b8",
    "a19ac60875fdbc914bed3b4903c2d425dcac0f08e677b8aa232720ebc643422e",
    "e0c800d05d7a7c8e0c2a1226847c6f20aec4ad3dd7522d1888bcf831f52bc3a8",
];

const BLOCKED_IDENTIFIER_SHA256: &[&str] = &[
    "1c29654cf7bdd9a681b607a703f42236b6b06e0d40a5f7a2bf69c950e09be6e0",
    "2b877f40fde4b5f182ddddacfcc7c3c007d4a3f22dd72b6fdbfc534504b3241e",
    "5bc640a1d2be970e37277721bdeddf9b4c3414446ba390e3bc1afbaa981ea1ad",
    "7dd80e045d793fadc988187e06527eec7212fb8120898a70a250001203ea2a63",
    "910daa97a4052206954d9a34471078f0a82539d7fe9b4724bc381f8f4ce8468f",
    "a6056b965f8e4384e0483c01b20732a740b99ab54e9a4df842eeb09267b9d13d",
    "d139c80c7dfeb9f96529c5716fc030dba805535d2a900a390be48c3420d0e7a6",
    "f64701d0c95645a57ba25650fe3ebec65c0fb2c73dda433af73aa22981228613",
    "f75dea3be680aa3664e0eb64a9abc2a6f56cfd056c5bf40c929153fc6929c902",
];

const BLOCKED_HOME_USER_SHA256: &[&str] = &[
    "2b877f40fde4b5f182ddddacfcc7c3c007d4a3f22dd72b6fdbfc534504b3241e",
    "3ee4c06d0e1c03de2ea3aeb869aa36844976ec07dd4959f848d9918699cd80cf",
];

const ALLOWED_EMAIL_DOMAINS: &[&str] = &["example.com", "example.org", "example.net", "github.com"];

const ALLOWED_EMAIL_SUFFIXES: &[&str] = &[
    ".example.com",
    ".example.org",
    ".example.net",
    ".example",
    ".test",
    ".invalid",
    ".localhost",
];

const ALLOWED_GITHUB_LOCAL_PARTS: &[&str] = &["git", "noreply"];

const ASSET_SUFFIXES: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "svg", "ico", "icns", "pdf", "zip", "gz", "woff", "woff2",
    "ttf", "otf", "dmg", "exe", "msi", "deb", "rpm", "py", "js", "ts", "rs",
];

const ALLOWED_HOME_USERS: &[&str] = &[
    "x", "xyz", "you", "alice", "alicebob", "tester", "test", "u", "...", "example", "user",
    "username", "someone", "name", "runner", "yourname", "demo",
];

const SKIP_SUFFIXES: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".gif", ".webp", ".ico", ".icns", ".pdf", ".zip", ".gz", ".woff",
    ".woff2", ".ttf", ".otf", ".dmg", ".exe", ".msi", ".deb", ".rpm", ".so", ".dylib", ".lock",
];

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub fn sha256_hex(data: &[u8]) -> String {
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut words = [0u32; 64];
        for (index, word) in words.iter_mut().take(16).enumerate() {
            let offset = index * 4;
            *word = u32::from_be_bytes([
                chunk[offset],
                chunk[offset + 1],
                chunk[offset + 2],
                chunk[offset + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = words[index - 15].rotate_right(7)
                ^ words[index - 15].rotate_right(18)
                ^ (words[index - 15] >> 3);
            let s1 = words[index - 2].rotate_right(17)
                ^ words[index - 2].rotate_right(19)
                ^ (words[index - 2] >> 10);
            words[index] = words[index - 16]
                .wrapping_add(s0)
                .wrapping_add(words[index - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for index in 0..64 {
            let sum1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choose = (e & f) ^ (!e & g);
            let temp1 = h
                .wrapping_add(sum1)
                .wrapping_add(choose)
                .wrapping_add(SHA256_K[index])
                .wrapping_add(words[index]);
            let sum0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = sum0.wrapping_add(majority);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }
    state.iter().map(|word| format!("{word:08x}")).collect()
}

fn digest(value: &str) -> String {
    sha256_hex(value.trim().to_ascii_lowercase().as_bytes())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivacyPolicy {
    pub blocked_domain_hashes: BTreeSet<String>,
    pub blocked_identifier_hashes: BTreeSet<String>,
    pub blocked_home_user_hashes: BTreeSet<String>,
    pub allowed_home_users: BTreeSet<String>,
}

impl Default for PrivacyPolicy {
    fn default() -> Self {
        Self {
            blocked_domain_hashes: BLOCKED_DOMAIN_SHA256
                .iter()
                .map(|value| (*value).to_string())
                .collect(),
            blocked_identifier_hashes: BLOCKED_IDENTIFIER_SHA256
                .iter()
                .map(|value| (*value).to_string())
                .collect(),
            blocked_home_user_hashes: BLOCKED_HOME_USER_SHA256
                .iter()
                .map(|value| (*value).to_string())
                .collect(),
            allowed_home_users: ALLOWED_HOME_USERS
                .iter()
                .map(|value| (*value).to_string())
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub path: String,
    pub line: usize,
    pub kind: &'static str,
    pub message: &'static str,
}

impl fmt::Display for Finding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}:{}: {}", self.path, self.line, self.message)
    }
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn valid_domain(candidate: &str) -> bool {
    let labels: Vec<&str> = candidate.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let Some(tld) = labels.last() else {
        return false;
    };
    if !(2..=63).contains(&tld.len()) || !tld.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return false;
    }
    labels[..labels.len() - 1].iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label.as_bytes()[0].is_ascii_alphanumeric()
            && label.as_bytes()[label.len() - 1].is_ascii_alphanumeric()
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    })
}

fn has_blocked_domain(line: &str, policy: &PrivacyPolicy) -> bool {
    if policy.blocked_domain_hashes.is_empty() {
        return false;
    }
    let bytes = line.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        let forbidden_before = index > 0
            && (bytes[index - 1].is_ascii_alphanumeric()
                || matches!(bytes[index - 1], b'@' | b'.' | b'_' | b'-'));
        if !bytes[index].is_ascii_alphanumeric() || forbidden_before {
            index += 1;
            continue;
        }
        let mut end_of_run = index;
        while end_of_run < bytes.len()
            && (bytes[end_of_run].is_ascii_alphanumeric()
                || matches!(bytes[end_of_run], b'.' | b'-'))
        {
            end_of_run += 1;
        }
        let mut matched_end = None;
        for end in (index + 1..=end_of_run).rev() {
            if end < bytes.len() && is_word(bytes[end]) {
                continue;
            }
            let candidate = &line[index..end];
            if valid_domain(candidate) {
                matched_end = Some((end, candidate));
                break;
            }
        }
        if let Some((end, candidate)) = matched_end {
            let labels: Vec<&str> = candidate.split('.').collect();
            for start in 0..labels.len() - 1 {
                let suffix = labels[start..].join(".").to_ascii_lowercase();
                if policy
                    .blocked_domain_hashes
                    .contains(&sha256_hex(suffix.as_bytes()))
                {
                    return true;
                }
            }
            index = end.max(index + 1);
        } else {
            index = end_of_run.max(index + 1);
        }
    }
    false
}

fn email_allowed(local: &str, domain: &str) -> bool {
    let domain = domain.trim_end_matches('.').to_ascii_lowercase();
    let tld = domain.rsplit('.').next().unwrap_or_default();
    if ASSET_SUFFIXES.contains(&tld) {
        return true;
    }
    if ALLOWED_EMAIL_DOMAINS.contains(&domain.as_str())
        || ALLOWED_EMAIL_SUFFIXES
            .iter()
            .any(|suffix| domain.ends_with(suffix))
    {
        return true;
    }
    if domain == "github.com"
        && ALLOWED_GITHUB_LOCAL_PARTS.contains(&local.to_ascii_lowercase().as_str())
    {
        return true;
    }
    domain == "users.noreply.github.com"
}

fn is_email_local(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'%' | b'+' | b'-')
}

fn has_disallowed_email(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] != b'@' {
            index += 1;
            continue;
        }
        let mut start = index;
        while start > 0 && is_email_local(bytes[start - 1]) {
            start -= 1;
        }
        let mut end = index + 1;
        while end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'.' | b'-'))
        {
            end += 1;
        }
        while end > index + 1 && matches!(bytes[end - 1], b'.' | b'-') {
            end -= 1;
        }
        if start < index && end > index + 1 {
            let local = &line[start..index];
            let domain = &line[index + 1..end];
            let boundary_ok = end == bytes.len() || !is_word(bytes[end]);
            if valid_domain(domain) && boundary_ok && !email_allowed(local, domain) {
                return true;
            }
        }
        index = end.max(index + 1);
    }
    false
}

fn home_user_allowed(raw_user: &str, policy: &PrivacyPolicy) -> bool {
    let mut user = raw_user.trim();
    if !user.is_empty() && !user.bytes().all(|byte| byte == b'.') {
        user = user.trim_end_matches('.');
    }
    user.is_empty()
        || policy
            .allowed_home_users
            .contains(&user.to_ascii_lowercase())
}

fn has_disallowed_home_path(line: &str, policy: &PrivacyPolicy) -> bool {
    for prefix in ["/Users/", "/home/"] {
        let mut cursor = 0usize;
        while let Some(relative) = line[cursor..].find(prefix) {
            let start = cursor + relative;
            let allowed_before = start == 0 || !is_word(line.as_bytes()[start - 1]);
            let user_start = start + prefix.len();
            let length = line[user_start..]
                .bytes()
                .take_while(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
                })
                .count();
            if allowed_before && length > 0 {
                let user = &line[user_start..user_start + length];
                if !home_user_allowed(user, policy) {
                    return true;
                }
            }
            cursor = user_start.max(start + 1);
        }
    }

    let lower = line.to_ascii_lowercase();
    let bytes = line.as_bytes();
    let mut search = 0usize;
    while let Some(relative) = lower[search..].find("users") {
        let users_start = search + relative;
        let mut cursor = users_start;
        let mut separators_before = 0usize;
        while cursor > 0 && matches!(bytes[cursor - 1], b'\\' | b'/') {
            cursor -= 1;
            separators_before += 1;
        }
        let has_drive = cursor >= 2
            && bytes[cursor - 2].is_ascii_alphabetic()
            && bytes[cursor - 1] == b':'
            && (cursor == 2 || !is_word(bytes[cursor - 3]));
        let after_users = users_start + "users".len();
        let mut separator_end = after_users;
        while separator_end < bytes.len() && matches!(bytes[separator_end], b'\\' | b'/') {
            separator_end += 1;
        }
        if has_drive && separators_before > 0 && separator_end > after_users {
            let length = line[separator_end..]
                .bytes()
                .take_while(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
                })
                .count();
            if length > 0 {
                let user = &line[separator_end..separator_end + length];
                if !home_user_allowed(user, policy) {
                    return true;
                }
            }
        }
        search = users_start + "users".len();
    }

    if !policy.blocked_home_user_hashes.is_empty() {
        let mut cursor = 0usize;
        while let Some(relative) = line[cursor..].find("~/") {
            let start = cursor + relative;
            let allowed_before = start == 0 || !is_word(line.as_bytes()[start - 1]);
            let user_start = start + 2;
            let length = line[user_start..]
                .bytes()
                .take_while(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
                })
                .count();
            if allowed_before && length > 0 {
                let user = &line[user_start..user_start + length];
                if policy.blocked_home_user_hashes.contains(&digest(user)) {
                    return true;
                }
            }
            cursor = user_start.max(start + 1);
        }
    }
    false
}

fn has_private_key(line: &str) -> bool {
    let begin = "-----BEGIN ";
    let Some(start) = line.find(begin) else {
        return false;
    };
    let rest = &line[start + begin.len()..];
    let Some(end) = rest.find("PRIVATE KEY-----") else {
        return false;
    };
    matches!(
        &rest[..end],
        "" | "RSA " | "EC " | "OPENSSH " | "DSA " | "PGP "
    )
}

fn word_boundary_before(bytes: &[u8], index: usize) -> bool {
    index == 0 || !is_word(bytes[index - 1])
}

fn count_chars(bytes: &[u8], start: usize, predicate: impl Fn(u8) -> bool) -> usize {
    bytes[start..]
        .iter()
        .take_while(|byte| predicate(**byte))
        .count()
}

fn credential_at(line: &str, bytes: &[u8], index: usize) -> bool {
    let rest = &line[index..];
    if rest.starts_with("github_pat_") {
        return count_chars(bytes, index + "github_pat_".len(), |byte| {
            byte.is_ascii_alphanumeric() || byte == b'_'
        }) >= 20;
    }
    if rest.len() >= 4
        && rest.starts_with("gh")
        && matches!(bytes[index + 2], b'p' | b'o' | b'u' | b's' | b'r')
        && bytes[index + 3] == b'_'
    {
        return count_chars(bytes, index + 4, |byte| byte.is_ascii_alphanumeric()) >= 20;
    }
    if rest.starts_with("AKIA") {
        let count = count_chars(bytes, index + 4, |byte| {
            byte.is_ascii_uppercase() || byte.is_ascii_digit()
        });
        let after = index + 4 + count;
        return count == 16 && (after == bytes.len() || !is_word(bytes[after]));
    }
    if rest.len() >= 5
        && rest.starts_with("xox")
        && matches!(bytes[index + 3], b'b' | b'a' | b'p' | b'r' | b's')
        && bytes[index + 4] == b'-'
    {
        return count_chars(bytes, index + 5, |byte| {
            byte.is_ascii_alphanumeric() || byte == b'-'
        }) >= 10;
    }
    if rest.starts_with("AIza") {
        return count_chars(bytes, index + 4, |byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
        }) >= 20;
    }
    false
}

fn jwt_at(line: &str, bytes: &[u8], index: usize) -> bool {
    let rest = &line[index..];
    if !rest.starts_with("eyJ") {
        return false;
    }
    let first_len = count_chars(bytes, index, |byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
    });
    if first_len < 13 {
        return false;
    }
    let dot1 = index + first_len;
    if bytes.get(dot1) != Some(&b'.') {
        return false;
    }
    let second_start = dot1 + 1;
    if !line[second_start..].starts_with("eyJ") {
        return false;
    }
    let second_len = count_chars(bytes, second_start, |byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
    });
    if second_len < 13 {
        return false;
    }
    let dot2 = second_start + second_len;
    if bytes.get(dot2) != Some(&b'.') {
        return false;
    }
    let third_start = dot2 + 1;
    let third_len = count_chars(bytes, third_start, |byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
    });
    if third_len < 10 {
        return false;
    }
    let end = third_start + third_len;
    end == bytes.len() || !is_word(bytes[end])
}

fn has_credential_token(line: &str) -> bool {
    let bytes = line.as_bytes();
    for index in 0..bytes.len() {
        if !line.is_char_boundary(index) || !word_boundary_before(bytes, index) {
            continue;
        }
        if credential_at(line, bytes, index) || jwt_at(line, bytes, index) {
            return true;
        }
    }
    false
}

fn add_candidate(candidates: &mut BTreeSet<String>, value: &str) {
    candidates.insert(value.to_ascii_lowercase());
}

fn add_camel_candidates(candidates: &mut BTreeSet<String>, value: &str) {
    let chars: Vec<char> = value.chars().collect();
    let mut start = 0usize;
    for index in 1..=chars.len() {
        let boundary = if index == chars.len() {
            true
        } else {
            let previous = chars[index - 1];
            let current = chars[index];
            (previous.is_ascii_lowercase() && current.is_ascii_uppercase())
                || (previous.is_ascii_uppercase()
                    && current.is_ascii_uppercase()
                    && chars
                        .get(index + 1)
                        .is_some_and(|next| next.is_ascii_lowercase()))
                || (previous.is_ascii_digit() != current.is_ascii_digit())
                || (!previous.is_ascii_alphanumeric() || !current.is_ascii_alphanumeric())
        };
        if boundary {
            if index > start {
                let piece: String = chars[start..index].iter().collect();
                add_candidate(candidates, &piece);
            }
            start = index;
        }
    }
}

fn identifier_candidates(token: &str) -> BTreeSet<String> {
    let mut candidates = BTreeSet::new();
    add_candidate(&mut candidates, token);
    for part in token.split(['-', '_', '.']).filter(|part| !part.is_empty()) {
        add_candidate(&mut candidates, part);
        add_camel_candidates(&mut candidates, part);
    }
    candidates
}

fn has_blocked_identifier(line: &str, policy: &PrivacyPolicy) -> bool {
    if policy.blocked_identifier_hashes.is_empty() {
        return false;
    }
    let bytes = line.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if !bytes[index].is_ascii_alphanumeric() {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_alphanumeric() {
            index += 1;
        }
        while index + 1 < bytes.len()
            && matches!(bytes[index], b'-' | b'_' | b'.')
            && bytes[index + 1].is_ascii_alphanumeric()
        {
            index += 1;
            while index < bytes.len() && bytes[index].is_ascii_alphanumeric() {
                index += 1;
            }
        }
        let token = &line[start..index];
        if identifier_candidates(token).iter().any(|candidate| {
            policy
                .blocked_identifier_hashes
                .contains(&sha256_hex(candidate.as_bytes()))
        }) {
            return true;
        }
    }
    false
}

pub fn scan_text(text: &str, path: &str, policy: &PrivacyPolicy) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (line_index, line) in text.lines().enumerate() {
        let line_number = line_index + 1;
        let mut push = |kind: &'static str, message: &'static str| {
            findings.push(Finding {
                path: path.to_string(),
                line: line_number,
                kind,
                message,
            });
        };
        if has_private_key(line) {
            push("private-key", "疑似 PEM 私钥块");
        }
        if has_credential_token(line) {
            push("credential-token", "疑似高置信度凭据或 JWT");
        }
        if has_blocked_domain(line, policy) {
            push("private-domain", "命中禁用私有域名（摘要匹配）");
        }
        if has_disallowed_email(line) {
            push("personal-email", "疑似个人邮箱地址");
        }
        if has_disallowed_home_path(line, policy) {
            push("private-home-path", "非占位用户主目录路径");
        }
        if has_blocked_identifier(line, policy) {
            push(
                "private-identifier",
                "命中禁用账户或内部远端标识（摘要匹配）",
            );
        }
    }
    findings
}

fn should_skip_path(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(
            component.as_os_str().to_str(),
            Some("target" | "node_modules" | ".git" | "dist" | "build" | "__pycache__")
        )
    })
}

fn walk_files(root: &Path, current: &Path, output: &mut Vec<String>) -> Result<(), String> {
    let mut entries: Vec<_> = fs::read_dir(current)
        .map_err(|error| format!("无法读取 {}: {error}", current.display()))?
        .collect::<Result<_, _>>()
        .map_err(|error| format!("无法遍历 {}: {error}", current.display()))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        if should_skip_path(&path) {
            continue;
        }
        if path.is_dir() {
            walk_files(root, &path, output)?;
        } else if path.is_file() {
            let relative = path
                .strip_prefix(root)
                .map_err(|error| format!("无法计算相对路径：{error}"))?
                .to_string_lossy()
                .replace('\\', "/");
            output.push(relative);
        }
    }
    Ok(())
}

pub fn repository_files(root: &Path) -> Result<Vec<String>, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z", "-co", "--exclude-standard"])
        .output();
    if let Ok(output) = output {
        if output.status.success() && !output.stdout.is_empty() {
            let mut files: Vec<String> = output
                .stdout
                .split(|byte| *byte == 0)
                .filter(|item| !item.is_empty())
                .map(|item| String::from_utf8_lossy(item).into_owned())
                .collect();
            files.sort();
            return Ok(files);
        }
    }
    let mut files = Vec::new();
    walk_files(root, root, &mut files)?;
    files.sort();
    Ok(files)
}

pub fn scan_repository(root: &Path, policy: &PrivacyPolicy) -> Result<Vec<Finding>, String> {
    let mut findings = Vec::new();
    for relative in repository_files(root)? {
        let lower = relative.to_ascii_lowercase();
        if SKIP_SUFFIXES.iter().any(|suffix| lower.ends_with(suffix)) {
            continue;
        }
        let path = root.join(&relative);
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let probe = &bytes[..bytes.len().min(8000)];
        if probe.contains(&0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        findings.extend(scan_text(&text, &relative, policy));
    }
    Ok(findings)
}

pub fn run(root: &Path) -> Result<(), String> {
    let policy = PrivacyPolicy::default();
    let findings = scan_repository(root, &policy)?;
    if findings.is_empty() {
        println!("当前版本未发现隐私信息");
        Ok(())
    } else {
        let details: Vec<String> = findings.iter().map(ToString::to_string).collect();
        Err(format!("发现疑似隐私信息：\n  {}", details.join("\n  ")))
    }
}
