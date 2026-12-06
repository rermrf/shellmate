//! Literal shell path completion. Never expands variables or executes shell code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Quote {
    Bare,
    Single,
    Double,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub directory: String,
    pub fragment: String,
    pub directories_only: bool,
    home: bool,
    quote: Quote,
    powershell: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub directory: bool,
}
pub const MAX_ENTRIES: usize = 4096;

impl Request {
    /// Only a simple command's last argument is completed. Compound commands,
    /// substitution, globs, assignments and incomplete escapes stay with the shell.
    pub fn parse(command: &str) -> Option<Self> {
        if command.len() > 8192 || command.chars().any(char::is_control) {
            return None;
        }
        let mut words = Vec::new();
        let mut word = String::new();
        let mut quote = Quote::Bare;
        let mut chars = command.chars().peekable();
        let mut started = false;
        let mut home = false;
        let mut closed_quote = false;
        while let Some(c) = chars.next() {
            match (quote, c) {
                (Quote::Bare, ' ') => {
                    if started {
                        words.push(std::mem::take(&mut word));
                    }
                    started = false;
                    home = false;
                    closed_quote = false;
                }
                (Quote::Bare, '\'') => {
                    quote = Quote::Single;
                    started = true;
                    closed_quote = false;
                }
                (Quote::Bare, '"') => {
                    quote = Quote::Double;
                    started = true;
                    closed_quote = false;
                }
                (Quote::Single, '\'') | (Quote::Double, '"') => {
                    quote = Quote::Bare;
                    closed_quote = true;
                }
                (Quote::Bare, '\\') => {
                    word.push(chars.next()?);
                    started = true;
                    closed_quote = false;
                }
                (Quote::Double, '\\') => {
                    let next = chars.next()?;
                    if !matches!(next, '$' | '`' | '"' | '\\') {
                        word.push('\\');
                    }
                    word.push(next);
                    closed_quote = false;
                }
                (
                    Quote::Bare,
                    '$' | '`' | '*' | '?' | '[' | ']' | '{' | '}' | '(' | ')' | ';' | '|' | '&'
                    | '<' | '>' | '!' | '=' | '#',
                )
                | (Quote::Double, '$' | '`' | '!') => return None,
                _ => {
                    if !started && quote == Quote::Bare && c == '~' {
                        home = true;
                    }
                    word.push(c);
                    started = true;
                    closed_quote = false;
                }
            }
        }
        if words.is_empty()
            || !started
            || closed_quote
            || word.starts_with('-')
            || word.contains(':')
        {
            return None;
        }
        let directories_only = words[0] == "cd";
        if directories_only && words.len() != 1 {
            return None;
        }
        if home && !word.starts_with("~/") {
            return None;
        }
        let word = if home {
            word.strip_prefix('~')?.strip_prefix('/').unwrap_or("")
        } else {
            word.as_str()
        };
        let (directory, fragment) = word.rsplit_once('/').map_or(("", word), |(d, f)| (d, f));
        let directory = if !home && word.starts_with('/') {
            format!("{directory}/")
        } else {
            directory.to_string()
        };
        if fragment.is_empty() && directory.is_empty() && !home {
            return None;
        }
        Some(Self {
            directory,
            fragment: fragment.into(),
            directories_only,
            home,
            quote,
            powershell: false,
        })
    }
    /// Literal PowerShell arguments: backslash is a path separator, backtick escapes.
    pub fn parse_powershell(command:&str)->Option<Self>{
        if command.len()>8192 || command.chars().any(char::is_control){return None;}
        let mut words=Vec::new();let mut word=String::new();let mut quote=Quote::Bare;
        let mut chars=command.chars().peekable();let mut started=false;let mut closed=false;
        while let Some(c)=chars.next(){
            match (quote,c) {
                (Quote::Bare,' ')=>{if started{words.push(std::mem::take(&mut word));}started=false;closed=false;},
                (Quote::Bare,'\'')=>{quote=Quote::Single;started=true;closed=false;},
                (Quote::Bare,'"')=>{quote=Quote::Double;started=true;closed=false;},
                (Quote::Single,'\'') if chars.peek()==Some(&'\'')=>{chars.next();word.push('\'');},
                (Quote::Single,'\'')|(Quote::Double,'"')=>{quote=Quote::Bare;closed=true;},
                (Quote::Bare|Quote::Double,'`')=>{word.push(chars.next()?);started=true;closed=false;},
                (Quote::Bare,'$'|'*'|'?'|'['|']'|'{'|'}'|'('|')'|';'|'|'|'&'|'<'|'>'|'='|'#')|(Quote::Double,'$')=>return None,
                _=>{word.push(if c=='\\'{'/'}else{c});started=true;closed=false;}
            }
        }
        if words.is_empty()||!started||closed||word.starts_with('-'){return None;}
        let directories_only=matches!(words[0].to_ascii_lowercase().as_str(),"cd"|"chdir"|"sl"|"set-location");
        let home=word.starts_with("~/");let word=if home{&word[2..]}else{word.as_str()};
        let (directory,fragment)=word.rsplit_once('/').map_or(("",word),|(d,f)|(d,f));
        let directory=if word.starts_with('/')||directory.ends_with(':'){format!("{directory}/")}else{directory.into()};
        Some(Self{directory,fragment:fragment.into(),directories_only,home,quote,powershell:true})
    }
    pub fn is_powershell(&self)->bool { self.powershell }
    pub fn uses_home(&self) -> bool {
        self.home
    }
    pub fn resolve(&self, cwd: Option<&str>, home: Option<&str>) -> Option<String> {
        if self.powershell {
            let absolute=|p:&str|p.starts_with("//") || (p.len()>=3 && p.as_bytes()[0].is_ascii_alphabetic() && p.as_bytes()[1]==b':' && matches!(p.as_bytes()[2],b'/'|b'\\'));
            if !self.home && absolute(&self.directory){return Some(self.directory.clone());}
            let base=if self.home {home?}else{cwd?};
            if !absolute(base){return None;}
            return Some(format!("{}/{}",base.trim_end_matches(['/', '\\']),self.directory));
        }
        let base = if self.home {
            home?
        } else if self.directory.starts_with('/') {
            return Some(self.directory.clone());
        } else {
            cwd?
        };
        if !base.starts_with('/') {
            return None;
        }
        // Preserve `..` across symlinks; lexical normalization changes its meaning.
        Some(format!("{}/{}", base.trim_end_matches('/'), self.directory))
    }
    pub fn matches(&self, name: &str) -> bool {
        name != "."
            && name != ".."
            && !name.contains('/')
            && !name.chars().any(char::is_control)
            && name.starts_with(&self.fragment)
            && (!name.starts_with('.') || self.fragment.starts_with('.'))
    }
    pub fn suffix(&self, entries: &[Entry]) -> Option<String> {
        self.suffixes(entries).into_iter().next()
    }
    pub fn suffixes(&self, entries: &[Entry]) -> Vec<String> {
        let mut candidates: Vec<_> = entries
            .iter()
            .filter(|e| self.matches(&e.name) && (!self.directories_only || e.directory))
            .filter(|e| e.name.len() > self.fragment.len() || e.directory)
            .collect();
        candidates.sort_by(|a, b| {
            b.directory
                .cmp(&a.directory)
                .then_with(|| a.name.cmp(&b.name))
        });
        let mut suffixes: Vec<_> = candidates
            .into_iter()
            .filter_map(|e| self.entry_suffix(e))
            .collect();
        suffixes.dedup();
        suffixes.truncate(20);
        suffixes
    }
    fn entry_suffix(&self, candidate: &Entry) -> Option<String> {
        let mut suffix = String::new();
        for c in candidate.name[self.fragment.len()..].chars() {
            if self.powershell {
                match self.quote {
                    Quote::Single if c=='\'' => suffix.push_str("''"),
                    Quote::Bare if !(c.is_alphanumeric() || "_./-".contains(c)) => {suffix.push('`');suffix.push(c);},
                    Quote::Double if "`\"$".contains(c) => {suffix.push('`');suffix.push(c);},
                    _=>suffix.push(c),
                }
                continue;
            }
            match self.quote {
                Quote::Bare => {
                    if !(c.is_alphanumeric() || "_./-".contains(c)) {
                        suffix.push('\\');
                    }
                    suffix.push(c);
                }
                Quote::Single => {
                    if c == '\'' {
                        suffix.push_str("'\\''");
                    } else {
                        suffix.push(c);
                    }
                }
                Quote::Double => {
                    if c == '!' {
                        suffix.push_str("\"'!'\"");
                    } else {
                        if "\\\"$`".contains(c) {
                            suffix.push('\\');
                        }
                        suffix.push(c);
                    }
                }
            }
        }
        if candidate.directory {
            suffix.push('/');
        } else {
            match self.quote {
                Quote::Single => suffix.push('\''),
                Quote::Double => suffix.push('"'),
                Quote::Bare => {}
            }
        }
        (!suffix.is_empty() && suffix.len() <= 8192).then_some(suffix)
    }
}

/// Bounded metadata-only read, run on a blocking worker. No file contents are read.
pub fn local_entries(
    request: &Request,
    cwd: Option<&str>,
    home: Option<&str>,
) -> Option<Vec<Entry>> {
    let dir = request.resolve(cwd, home)?;
    let mut result = Vec::new();
    for (i, entry) in std::fs::read_dir(dir).ok()?.enumerate() {
        if i >= MAX_ENTRIES {
            return None;
        }
        let entry = entry.ok()?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !request.matches(&name) {
            continue;
        }
        let kind = entry.file_type().ok()?;
        let directory = if kind.is_symlink() {
            entry.path().metadata().ok().is_some_and(|s| s.is_dir())
        } else {
            kind.is_dir()
        };
        result.push(Entry { name, directory });
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg(unix)]
    fn appended_escapes_roundtrip_through_bash_and_zsh_as_one_literal_argument() {
        let name = "a'\"$`! b;文档.md";
        for prefix in ["printf '%s' a", "printf '%s' 'a", "printf '%s' \"a"] {
            let suffix = Request::parse(prefix)
                .unwrap()
                .suffix(&[Entry {
                    name: name.into(),
                    directory: false,
                }])
                .unwrap();
            for shell in ["/bin/bash", "/bin/zsh"] {
                let output = std::process::Command::new(shell)
                    .args(["-f", "-c", &format!("{prefix}{suffix}")])
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                assert_eq!(
                    String::from_utf8(output.stdout).unwrap(),
                    name,
                    "{shell} {prefix}"
                );
            }
        }
    }
    fn entries() -> Vec<Entry> {
        vec![
            Entry {
                name: "projects".into(),
                directory: true,
            },
            Entry {
                name: "program.txt".into(),
                directory: false,
            },
            Entry {
                name: "README 文档.md".into(),
                directory: false,
            },
            Entry {
                name: "a'\"$`! b".into(),
                directory: false,
            },
        ]
    }
    #[test]
    fn parses_paths_without_evaluating_shell_syntax() {
        for command in [
            "codex",
            "cat $HOME/a",
            "cat $(pwd)/a",
            "cat `pwd`/a",
            "cat a*",
            "echo ok; cat a",
            "cd -",
            "cd one two",
            "cat ~/bob/\\",
            "cat ~bob/a",
            "cat ssh:folder",
            "X=1 cat a",
            "cat ./a > b",
        ] {
            assert!(Request::parse(command).is_none(), "{command}");
        }
        let r = Request::parse("cd pro").unwrap();
        assert!(r.directories_only);
        assert_eq!(r.suffix(&entries()).as_deref(), Some("jects/"));
        let r = Request::parse("cat ./REA").unwrap();
        assert_eq!(r.resolve(Some("/tmp"), None).as_deref(), Some("/tmp/."));
        assert_eq!(r.suffix(&entries()).as_deref(), Some("DME\\ 文档.md"));
        let r = Request::parse("cat ~/REA").unwrap();
        assert_eq!(
            r.resolve(Some("/wrong"), Some("/remote/home")).as_deref(),
            Some("/remote/home/")
        );
        assert_eq!(
            Request::parse("cat /etc/ho")
                .unwrap()
                .resolve(None, None)
                .as_deref(),
            Some("/etc/")
        );
    }
    #[test]
    fn quotes_and_metacharacters_are_appended_as_literal_filenames() {
        for (command, suffix) in [
            ("cat a", "\\'\\\"\\$\\`\\!\\ b"),
            ("cat 'a", "'\\''\"$`! b'"),
            ("cat \"a", "'\\\"\\$\\`\"'!'\" b\""),
        ] {
            assert_eq!(
                Request::parse(command).unwrap().suffix(&entries()).unwrap(),
                suffix
            );
        }
        assert_eq!(
            Request::parse("cd 'pro")
                .unwrap()
                .suffix(&entries())
                .as_deref(),
            Some("jects/")
        );
        assert!(Request::parse("cat 'done'").is_none());
    }
    #[test]
    fn directory_reads_follow_matching_links_and_hide_dotfiles() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("projects")).unwrap();
        std::fs::write(root.path().join(".private"), "").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("projects", root.path().join("project-link")).unwrap();
        let r = if cfg!(windows) { Request::parse_powershell("cd pro") } else { Request::parse("cd pro") }.unwrap();
        let entries = local_entries(&r, root.path().to_str(), None).unwrap();
        assert!(entries.iter().any(|e| e.name == "projects"));
        #[cfg(unix)]
        assert!(entries.iter().any(|e| e.name == "project-link"));
        assert!(entries.iter().all(|e| e.directory));
        assert!(!r.matches(".private"));
        assert!(Request::parse("cat .p").unwrap().matches(".private"));
    }
}

#[cfg(test)]
mod powershell_tests {
    use super::*;
    #[test]
    fn windows_paths_and_quoting_do_not_use_posix_escapes() {
        let request=Request::parse_powershell(r"cd C:\Users\de").unwrap();
        assert_eq!(request.resolve(None,None).as_deref(),Some("C:/Users"));
        assert_eq!(request.suffix(&[Entry{name:"demo folder".into(),directory:true}]).as_deref(),Some("mo` folder/"));
        let request=Request::parse_powershell("Get-Content 'a").unwrap();
        assert_eq!(request.suffix(&[Entry{name:"a'b.txt".into(),directory:false}]).as_deref(),Some("''b.txt'"));
        assert!(Request::parse_powershell("Get-Content $secret").is_none());
        assert_eq!(Request::parse_powershell("cd ./pro").unwrap().resolve(Some("C:/Users/demo"),None).as_deref(),Some("C:/Users/demo/."));
        assert!(Request::parse(r"cd C:\Users\de").is_none());
    }
}
