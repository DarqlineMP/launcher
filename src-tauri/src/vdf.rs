//! Steam's text KeyValues format (`libraryfolders.vdf`, `appmanifest_*.acf`): quoted keys, quoted values or `{}`
//! blocks, `//` comments, `\\` and `\"` escapes. Only what the launcher reads from those two files.

use std::collections::BTreeMap;

#[derive(Debug, PartialEq, Eq)]
pub enum Value {
    Text(String),
    Block(Node),
}

/// Keys of one block; Steam's own files never repeat a key in a block, a repeat keeps the last value.
pub type Node = BTreeMap<String, Value>;

/// The top level of a file, `None` when it is not well-formed.
pub fn parse(text: &str) -> Option<Node> {
    let mut tokens = Tokens { rest: text };
    let node = block(&mut tokens, false)?;
    Some(node)
}

pub fn text<'a>(node: &'a Node, key: &str) -> Option<&'a str> {
    match node.get(key)? {
        Value::Text(s) => Some(s),
        Value::Block(_) => None,
    }
}

pub fn child<'a>(node: &'a Node, key: &str) -> Option<&'a Node> {
    match node.get(key)? {
        Value::Block(b) => Some(b),
        Value::Text(_) => None,
    }
}

enum Token {
    Str(String),
    Open,
    Close,
}

struct Tokens<'a> {
    rest: &'a str,
}

impl Tokens<'_> {
    fn next(&mut self) -> Option<Option<Token>> {
        loop {
            self.rest = self.rest.trim_start();
            if let Some(after) = self.rest.strip_prefix("//") {
                self.rest = after.split_once('\n').map_or("", |(_, r)| r);
                continue;
            }
            break;
        }
        let mut chars = self.rest.chars();
        let Some(c) = chars.next() else { return Some(None) };
        match c {
            '{' => {
                self.rest = chars.as_str();
                Some(Some(Token::Open))
            }
            '}' => {
                self.rest = chars.as_str();
                Some(Some(Token::Close))
            }
            '"' => {
                let mut out = String::new();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            'n' => out.push('\n'),
                            't' => out.push('\t'),
                            other => out.push(other),
                        },
                        other => out.push(other),
                    }
                }
                self.rest = chars.as_str();
                Some(Some(Token::Str(out)))
            }
            _ => None,
        }
    }
}

fn block(tokens: &mut Tokens<'_>, nested: bool) -> Option<Node> {
    let mut node = Node::new();
    loop {
        let key = match tokens.next()? {
            Some(Token::Str(key)) => key,
            Some(Token::Close) if nested => return Some(node),
            None if !nested => return Some(node),
            _ => return None,
        };
        let value = match tokens.next()?? {
            Token::Str(s) => Value::Text(s),
            Token::Open => Value::Block(block(tokens, true)?),
            Token::Close => return None,
        };
        node.insert(key, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_library_folders() {
        let file = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"C:\\Program Files (x86)\\Steam"
		"apps"		{ "228980"		"1" }
	}
	// a comment
	"1" { "path" "D:\\SteamLibrary" "apps" { "1547000" "20290324612" } }
}"#;
        let root = parse(file).expect("parses");
        let folders = child(&root, "libraryfolders").expect("folders");
        let second = child(folders, "1").expect("library 1");
        assert_eq!(text(second, "path"), Some(r"D:\SteamLibrary"));
        assert!(child(second, "apps").expect("apps").contains_key("1547000"));
    }

    #[test]
    fn malformed_files_give_none() {
        for bad in [
            r#""a" { "b" "c""#,
            r#""a" }"#,
            r#""a" "b" }"#,
            r#""a"#,
            "a b",
            r#""k" "unterminated"#,
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(parse(""), Some(Node::new()));
    }
}
