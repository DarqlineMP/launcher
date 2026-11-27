//! Cleans the end of a client log before it can be sent (docs/crash-reports.md §Sending): nicknames, server addresses,
//! IP addresses, URLs (a server's pages and its auth sites), the Windows user's name and profile path, and server-given
//! texts are replaced by placeholders. The
//! player sees the result in full before it goes anywhere.

/// What the launcher knows besides the log: the nickname, the servers and the Windows user.
#[derive(Default)]
pub struct Known {
    pub nicks: Vec<String>,
    pub hosts: Vec<String>,
    pub user: Option<String>,
}

/// Needles shorter than this would mangle the log more than they protect: a nickname has at least 3 characters.
const MIN_NEEDLE: usize = 3;

/// Lines whose rest is text from the server, which may name other players.
const SERVER_TEXT: [&str; 2] = ["[NET] kicked by server: ", "[NET] connect refused - "];

pub fn scrub(log: &str, known: &Known) -> String {
    let mut nicks = known.nicks.clone();
    let mut hosts = known.hosts.clone();
    // The client logs the nickname and server it was given; take those too, whatever the launcher remembers now.
    for line in log.lines() {
        if let Some(v) =
            quoted_after(line, "nick='", "' server=").or_else(|| quoted_after(line, "name='", "' version="))
        {
            nicks.push(v.to_string());
        }
        if let Some(v) = line.split(" server=").nth(1).and_then(|r| r.split(':').next()) {
            hosts.push(v.trim().to_string());
        }
    }
    let mut out: String = log
        .split_inclusive('\n')
        .map(
            |line| match SERVER_TEXT.iter().find_map(|p| line.find(p).map(|i| i + p.len())) {
                Some(cut) => {
                    let end = if line.ends_with('\n') { "\n" } else { "" };
                    format!("{}<removed>{end}", &line[..cut])
                }
                None => line.to_string(),
            },
        )
        .collect();
    out = urls(&profile_paths(&out));
    let mut needles: Vec<(String, &str)> = nicks
        .into_iter()
        .map(|n| (n, "<nick>"))
        .chain(hosts.into_iter().map(|h| (h, "<server>")))
        .chain(known.user.clone().map(|u| (u, "<user>")))
        .filter(|(n, _)| n.chars().count() >= MIN_NEEDLE)
        .collect();
    // The longest first, so a nickname inside another one leaves no tail.
    needles.sort_by_key(|(n, _)| std::cmp::Reverse(n.len()));
    for (needle, with) in &needles {
        out = replace_ignore_ascii_case(&out, needle, with);
    }
    ipv6(&ipv4(&out))
}

/// The value between `open` and `close`: a nickname may hold an apostrophe, so the field after it ends the value.
fn quoted_after<'a>(line: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let rest = &line[line.find(open)? + open.len()..];
    rest.find(close).or_else(|| rest.rfind('\'')).map(|end| &rest[..end])
}

fn replace_ignore_ascii_case(text: &str, needle: &str, with: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let needle = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    // ASCII lowercasing keeps every byte offset, so offsets found in `lower` cut `text` on the same boundaries.
    while let Some(i) = lower[at..].find(&needle) {
        out.push_str(&text[at..at + i]);
        out.push_str(with);
        at += i + needle.len();
    }
    out.push_str(&text[at..]);
    out
}

/// Every `http://` or `https://` URL becomes `<url>`: up to a space, a control character, `"`, `<` or `>`, less what
/// closes the text around it (an unmatched `)` or `]`, a trailing `'`, `.`, `,` or `;`). A URL's own brackets go with it.
fn urls(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(i) = ["http://", "https://"].iter().filter_map(|s| lower[at..].find(s)).min() {
        let start = at + i;
        let mut end = text[start..]
            .find(|c: char| c.is_whitespace() || c.is_control() || "\"<>".contains(c))
            .map_or(text.len(), |n| start + n);
        loop {
            let url = &text[start..end];
            let unmatched = |open: char, close: char| {
                url.ends_with(close) && url.matches(open).count() < url.matches(close).count()
            };
            if url.ends_with(['\'', '.', ',', ';']) || unmatched('(', ')') || unmatched('[', ']') {
                end -= 1;
            } else {
                break;
            }
        }
        out.push_str(&text[at..start]);
        out.push_str("<url>");
        at = end;
    }
    out.push_str(&text[at..]);
    out
}

/// `X:\Users\<name>\` becomes `%USERPROFILE%\`, whatever the drive and the case.
fn profile_paths(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(i) = lower[at..].find(":\\users\\") {
        let start = at + i;
        let name_start = start + ":\\users\\".len();
        let Some(drive) = text[..start].chars().next_back().filter(char::is_ascii_alphabetic) else {
            out.push_str(&text[at..name_start]);
            at = name_start;
            continue;
        };
        let name_len = text[name_start..]
            .find(|c: char| c == '\\' || c == '\'' || c == '"' || c.is_control())
            .unwrap_or(text.len() - name_start);
        out.push_str(&text[at..start - drive.len_utf8()]);
        out.push_str("%USERPROFILE%");
        at = name_start + name_len;
    }
    out.push_str(&text[at..]);
    out
}

/// Dotted quads with every part up to 255, not inside a longer run of digits and dots.
fn ipv4(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut copied = 0;
    while i < b.len() {
        let boundary = i == 0 || !(b[i - 1].is_ascii_digit() || b[i - 1] == b'.');
        if boundary
            && b[i].is_ascii_digit()
            && let Some(len) = quad_len(&b[i..])
        {
            out.push_str(&text[copied..i]);
            out.push_str("<ip>");
            i += len;
            copied = i;
            continue;
        }
        i += 1;
    }
    out.push_str(&text[copied..]);
    out
}

fn quad_len(b: &[u8]) -> Option<usize> {
    let mut i = 0;
    for part in 0..4 {
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() && i - start < 3 {
            i += 1;
        }
        if i == start || std::str::from_utf8(&b[start..i]).ok()?.parse::<u16>().ok()? > 255 {
            return None;
        }
        if part < 3 {
            if b.get(i) != Some(&b'.') {
                return None;
            }
            i += 1;
        }
    }
    let next = b.get(i);
    let run_goes_on =
        next.is_some_and(u8::is_ascii_digit) || (next == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit));
    (!run_goes_on).then_some(i)
}

/// Runs of hex groups and colons that hold `::` or at least four groups; times like `13:38:59` have three.
fn ipv6(text: &str) -> String {
    let is_part = |c: char| c.is_ascii_hexdigit() || c == ':';
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        let groups: Vec<&str> = run.split(':').collect();
        let compressed = run.contains("::") && run.len() > 2;
        let full = groups.len() >= 5 && groups.iter().all(|g| !g.is_empty());
        let ok = groups.iter().all(|g| g.len() <= 4) && (compressed || full);
        if ok {
            out.push_str("<ip>");
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    let mut prev: Option<char> = None;
    for c in text.chars() {
        // A run starts only after a separator: `0x7FF7:` is a word, not an address.
        let starts_ok = !run.is_empty() || prev.is_none_or(|p| !(p.is_ascii_alphanumeric() || p == '_'));
        if is_part(c) && starts_ok {
            run.push(c);
        } else {
            let tail_word = !run.is_empty() && (c.is_ascii_alphanumeric() || c == '_');
            if tail_word {
                // The run is the start of a longer word: keep it as it was.
                out.push_str(&run);
                run.clear();
            } else {
                flush(&mut run, &mut out);
            }
            out.push(c);
        }
        prev = Some(c);
    }
    flush(&mut run, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known() -> Known {
        Known {
            nicks: vec!["darkstussy".into()],
            hosts: vec!["play.darqline.com".into()],
            user: Some("someone".into()),
        }
    }

    #[test]
    fn nick_server_ip_and_profile_are_removed() {
        let log = "[13:38:59] [INFO] [CFG] C:\\Users\\someone\\OneDrive\\Документы\\DarqlineMP\\darqlinemp.cfg -> nick='Влад' server=myhost.example:23277\n\
                   [13:39:08] [INFO] [NET] Sent ClientHello name='Влад' version=142\n\
                   [13:39:08] [INFO] [LAUNCHER] Connect to 51.195.47.138:23277\n\
                   [13:39:09] [INFO] [VIEW] page failed: http://play.darqline.com:23277/x (DarkStussy)\n\
                   [13:39:10] [INFO] [NET] kicked by server: banned by Bob\n\
                   [13:39:11] [INFO] [NET] connect refused - the name Bob is taken\n\
                   [13:39:12] [INFO] [CORE] someone d:\\users\\someone-else\\x.dll\n";
        let out = scrub(log, &known());
        for gone in [
            "Влад",
            "myhost",
            "51.195",
            "play.darqline",
            "DarkStussy",
            "Bob",
            "someone",
        ] {
            assert!(!out.contains(gone), "{gone} left in:\n{out}");
        }
        assert!(out.contains("[CFG] %USERPROFILE%\\OneDrive\\"), "{out}");
        assert!(out.contains("nick='<nick>' server=<server>:23277"), "{out}");
        assert!(out.contains("Connect to <ip>:23277"), "{out}");
        assert!(out.contains("kicked by server: <removed>\n"), "{out}");
        assert!(
            out.contains("[13:39:12] [INFO] [CORE] <user> %USERPROFILE%\\x.dll"),
            "{out}"
        );
    }

    #[test]
    fn page_urls_and_auth_sites_are_removed() {
        let log = "[10:04:19] [INFO] [CEF] page 1 -> https://gangwars.dlmp.invalid/ui/login.html\n\
                   [10:04:20] [WARN] [VIEW] console: blocked (https://login.example.org/session?u=x)\n\
                   [10:04:21] [INFO] [VIEW] site HTTP://Auth.Example.ORG:8443/a b\n";
        let log = format!("{log}[10:04:22] [WARN] [VIEW] see https://example.org/sign-in(v2)?state=secret, then\n");
        let out = scrub(&log, &Known::default());
        assert!(out.contains("see <url>, then"), "{out}");
        for gone in ["gangwars", "login.example", "Auth.Example", "u=x", "secret"] {
            assert!(!out.contains(gone), "{gone} left in:\n{out}");
        }
        assert!(out.contains("[CEF] page 1 -> <url>\n"), "{out}");
        assert!(out.contains("blocked (<url>)"), "{out}");
        assert!(out.contains("site <url> b"), "{out}");
    }

    #[test]
    fn a_nickname_with_an_apostrophe_is_removed_whole() {
        let log = "[CFG] x.cfg -> nick='O'Brien' server=127.0.0.1:23277\n[NET] Sent ClientHello name='O'Brien' version=142\nO'Brien joined\n";
        let out = scrub(log, &Known::default());
        assert!(!out.contains("Brien"), "{out}");
        assert!(out.contains("nick='<nick>' server=<server>:23277"), "{out}");
    }

    #[test]
    fn the_rest_of_the_log_stays() {
        let log = "[13:39:00] [INFO] [REGISTRY] crashfix.ped2player-conversations hooked @ 0x7FF7A7A626F0 (deferred)\n\
                   [13:39:06] [INFO] [BOOT] connect camera up: src=(236.1,-2133.1,73.7) look=(243.4,-2120.0,72.9)\n\
                   windows 10.0.26200 client 0.1.0-alpha.9 at 1.2.3.4.5 dead:beef cafe:1:2\n";
        assert_eq!(scrub(log, &Known::default()), log);
    }

    #[test]
    fn addresses() {
        assert_eq!(ipv4("a 10.0.0.1:23277 b"), "a <ip>:23277 b");
        assert_eq!(ipv4("256.1.1.1 1.2.3"), "256.1.1.1 1.2.3");
        assert_eq!(ipv4("(127.0.0.1)"), "(<ip>)");
        assert_eq!(
            ipv6("at [2001:db8::1]:23277 and ::1 and fe80::1%3"),
            "at [<ip>]:23277 and <ip> and <ip>%3"
        );
        assert_eq!(ipv6("2001:0db8:85a3:0000:0000:8a2e:0370:7334 x"), "<ip> x");
        assert_eq!(ipv6("[13:38:59] 0xABCD:1:2:3:4"), "[13:38:59] 0xABCD:1:2:3:4");
    }

    #[test]
    fn short_needles_are_skipped() {
        let k = Known {
            nicks: vec!["ab".into()],
            hosts: vec![],
            user: Some("me".into()),
        };
        assert_eq!(scrub("about me\n", &k), "about me\n");
    }
}
