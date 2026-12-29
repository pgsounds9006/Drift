use super::{
    Candidate, Clock, Duplicate, INVALID, Result,
    ranges::{Range, Scalar},
};
use drift_core::v1::ItemKind;
use regex::{Regex, RegexBuilder};
use std::borrow::Cow;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

#[derive(Default, Clone, Copy)]
pub(super) struct Mode {
    sensitive: bool,
    metric: bool,
    star_all: bool,
    path: Option<bool>,
    regex: bool,
    literal: bool,
    whole: bool,
    start: bool,
    end: bool,
    prefix: bool,
    suffix: bool,
    diacritics: bool,
    stem: bool,
    extension: bool,
    no_space: bool,
    no_punctuation: bool,
}

impl Mode {
    pub fn regex(self) -> bool {
        self.regex
    }
    pub fn modifiers<'a>(
        &mut self,
        mut value: &'a str,
        filters: &mut Vec<Predicate>,
    ) -> Result<&'a str> {
        while let Some((modifier, next)) = value.split_once(':') {
            match modifier.to_ascii_lowercase().replace('-', "").as_str() {
                "file" | "files" => filters.push(Predicate::kind(ItemKind::File)),
                "folder" | "folders" | "dir" | "isfolder" => {
                    filters.push(Predicate::kind(ItemKind::Folder))
                }
                "metric" => self.metric = true,
                "nometric" => self.metric = false,
                "starall" => self.star_all = true,
                "nostarall" => self.star_all = false,
                "noregex" => self.regex = false,
                "case" => self.sensitive = true,
                "nocase" => self.sensitive = false,
                "path" => self.path = Some(true),
                "nopath" => self.path = Some(false),
                "regex" => {
                    self.regex = true;
                    return Ok(next);
                }
                "wildcards" => {
                    self.literal = false;
                    self.whole = true;
                }
                "nowildcards" => self.literal = true,
                "nowhole" | "nowholefilename" | "nowfn" | "noentire" | "noexact" => {
                    self.whole = false
                }
                "nowholewords" | "nowholeword" | "noww" => {
                    self.prefix = false;
                    self.suffix = false;
                }
                "whole" | "wholefilename" | "wfn" | "entire" | "exact" => self.whole = true,
                "startwith" | "startswith" => self.start = true,
                "endwith" | "endswith" => self.end = true,
                "prefix" => self.prefix = true,
                "suffix" => self.suffix = true,
                "wholewords" | "wholeword" | "ww" => {
                    self.prefix = true;
                    self.suffix = true;
                }
                "diacritics" => self.diacritics = true,
                "nodiacritics" => self.diacritics = false,
                "stem" => self.stem = true,
                "extension" => self.extension = true,
                "ignorewhitespace" => self.no_space = true,
                "ignorepunctuation" => self.no_punctuation = true,
                name => {
                    let Some(ext) = preset(name) else { break };
                    filters.push(Predicate::extensions(ext)?);
                    // A filter macro starts a new expression for its argument.
                    *self = Self::default();
                }
            }
            value = next;
        }
        Ok(value)
    }
    fn normalized(self, value: &str) -> Cow<'_, str> {
        if self.regex {
            return Cow::Borrowed(value);
        }
        let fold = !self.diacritics
            && !value.is_ascii()
            && value.chars().any(
                |c| matches!(c,'\u{c0}'..='\u{24f}'|'\u{300}'..='\u{36f}'|'\u{1e00}'..='\u{1eff}'),
            );
        if !(fold || self.no_space || self.no_punctuation) {
            return Cow::Borrowed(value);
        }
        let keep = |c: &char| {
            !((self.no_space && c.is_whitespace())
                || (self.no_punctuation && c.is_ascii_punctuation()))
        };
        if fold {
            Cow::Owned(
                value
                    .nfd()
                    .filter(|&c| !is_combining_mark(c))
                    .nfc()
                    .filter(keep)
                    .collect(),
            )
        } else {
            Cow::Owned(value.chars().filter(keep).collect())
        }
    }
}

// Default extension groups are part of the query language. They never
// inspect the shell's per-machine associations or user-defined macros.
fn preset(name: &str) -> Option<&'static str> {
    Some(match name {
        "doc" => {
            "cpp;csv;doc;docm;docx;dot;dotx;htm;html;java;odt;pdf;pps;ppsx;ppt;pptm;pptx;rtf;sldx;txt;wpd;wps;wri;xls;xlsb;xlsm;xlsx;xml"
        }
        "audio" => {
            "aac;ac3;aif;aiff;au;cda;dts;flac;it;m4a;m4b;m4p;mid;midi;mod;mp2;mp3;mpa;ogg;ra;wav;wma"
        }
        "video" => {
            "3g2;3gp;asf;avi;divx;flv;m2ts;m2v;m4v;mkv;mov;mp4;mpe;mpeg;mpg;mts;ogm;ogv;rm;rmvb;ts;vob;webm;wmv"
        }
        "pic" | "image" => "bmp;gif;ico;jpe;jpeg;jpg;png;psd;tif;tiff;webp;wmf",
        "zip" => "7z;ace;arj;bz2;cab;gz;gzip;jar;rar;tar;tgz;z;zip",
        "exe" => "bat;cmd;exe;msi;msp;scr",
        _ => return None,
    })
}

#[derive(PartialEq)]
enum Field {
    Name,
    Full,
    Parent,
    Ancestor,
    ParentName,
    Extension,
    ExtensionList,
    Stem,
}
enum Check {
    All,
    Duplicate(Duplicate),
    Child(Option<ItemKind>, Box<Check>),
    ChildCount(Option<ItemKind>, Range),
    Pattern(Field, Regex, Mode),
    Number(Scalar, Range),
    Attributes {
        hidden: bool,
        system: bool,
        folder: bool,
        link: bool,
    },
}
pub(super) struct Predicate {
    kind: Option<ItemKind>,
    test: Check,
}

// Expand after tokenization so a literal space, quote or ! cannot change
// grouping. Unknown ampersand sequences remain part of the name.
fn entities(raw: &str) -> Result<String> {
    let mut text = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some((prefix, after)) = rest.split_once('&') {
        text.push_str(prefix);
        rest = after;
        let Some((code, tail)) = after.split_once(':') else {
            text.push('&');
            break;
        };
        let ch = match code {
            "sp" => ' ',
            "vert" => '|',
            "excl" => '!',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            _ if code.starts_with('#') => {
                let n = if let Some(hex) =
                    code.strip_prefix("#x").or_else(|| code.strip_prefix("#X"))
                {
                    u32::from_str_radix(hex, 16)
                } else {
                    code[1..].parse()
                };
                n.ok()
                    .and_then(char::from_u32)
                    .filter(|&c| c != '\0')
                    .ok_or(INVALID)?
            }
            _ => {
                text.push('&');
                continue;
            }
        };
        text.push(ch);
        rest = tail;
    }
    text.push_str(rest);
    Ok(text)
}

fn wildcard(pattern: &str, star_all: bool) -> String {
    let mut expression = String::new();
    let mut rest = pattern;
    while let Some(at) = rest.find(['*', '?']) {
        expression.push_str(&regex::escape(&rest[..at]));
        let single = rest.as_bytes()[at] == b'?';
        rest = &rest[at + 1..];
        if single {
            expression.push_str(r"[^\\]");
        } else {
            let recursive = star_all || rest.starts_with('*');
            expression.push_str(if recursive { r".*" } else { r"[^\\]*" });
            rest = rest.trim_start_matches('*');
        }
    }
    expression.push_str(&regex::escape(rest));
    expression
}

// File lists accept both semicolon-delimited quoted entries and legacy
// pipe-delimited lists. Compile a single whole-name or full-path matcher.
fn file_list(raw: &str, mut mode: Mode) -> Result<Check> {
    let mut quoted = false;
    let parts = raw
        .split(|c| {
            if c == '"' {
                quoted = !quoted;
            }
            c == '|' || (c == ';' && !quoted)
        })
        .filter(|part| !part.is_empty())
        .map(|part| entities(&part.replace('"', "")).map(|p| p.replace('/', "\\")))
        .collect::<Result<Vec<_>>>()?;
    if parts.is_empty() {
        return Err(INVALID);
    }
    let full = parts.iter().any(|p| p.contains('\\'));
    mode.diacritics = true;
    let mut choices = Vec::new();
    for part in parts {
        let prefix = if full && !part.contains('\\') {
            r".*\\"
        } else {
            ""
        };
        let name = mode.normalized(&part);
        let pattern = if mode.literal {
            regex::escape(&name)
        } else {
            wildcard(&name, mode.star_all)
        };
        choices.push(format!("{prefix}{pattern}"));
    }
    compile(
        if full { Field::Full } else { Field::Name },
        &format!(r"\A(?:{})\z", choices.join("|")),
        mode,
    )
}

fn pattern(field: Field, raw: &str, mode: Mode) -> Result<Check> {
    let text = mode.normalized(raw);
    let wild = !mode.literal && text.contains(['*', '?']);
    let ext = field == Field::ExtensionList;
    let anchored = ext || field == Field::Parent || mode.whole || (wild && !mode.regex);
    let mut source = if mode.regex {
        text.into_owned()
    } else if ext {
        format!(
            "(?:{})",
            text.split(';')
                .map(|s| wildcard(
                    s.strip_prefix("*.").unwrap_or(s).trim_start_matches('.'),
                    false
                ))
                .collect::<Vec<_>>()
                .join("|")
        )
    } else if wild {
        wildcard(
            &text,
            mode.star_all || field == Field::Full && text.starts_with('*'),
        )
    } else {
        regex::escape(&text)
    };
    if mode.prefix {
        source = format!(r"\b(?:{source})");
    }
    if mode.suffix {
        source = format!(r"(?:{source})\b");
    }
    if anchored || mode.start {
        source = format!(r"\A(?:{source})");
    }
    if anchored || mode.end {
        source = format!(r"(?:{source})\z");
    }
    compile(field, &source, mode)
}

fn compile(field: Field, source: &str, mode: Mode) -> Result<Check> {
    let compiled = RegexBuilder::new(source)
        .case_insensitive(!mode.sensitive)
        .size_limit(2 * 1024 * 1024)
        .dfa_size_limit(1024 * 1024)
        .build()
        .map_err(|_| INVALID)?;
    Ok(Check::Pattern(field, compiled, mode))
}

impl Predicate {
    fn kind(kind: ItemKind) -> Self {
        Self {
            kind: Some(kind),
            test: Check::All,
        }
    }

    fn extensions(body: &str) -> Result<Self> {
        Ok(Self {
            kind: Some(ItemKind::File),
            test: pattern(Field::ExtensionList, body, Mode::default())?,
        })
    }

    pub fn new(value: &str, mode: Mode, clock: Clock) -> Result<Self> {
        let mut kind = None;
        let quoted = value.starts_with('"');
        if !mode.regex
            && !quoted
            && let Some((function, entries)) = value.split_once(':')
            && (function.eq_ignore_ascii_case("filelist")
                || function.eq_ignore_ascii_case("file-list"))
        {
            return Ok(Self {
                kind,
                test: file_list(entries, mode)?,
            });
        }
        let clean = entities(&value.replace('"', ""))?;
        let check = if mode.regex {
            pattern(
                if mode.path == Some(true) {
                    Field::Full
                } else {
                    Field::Name
                },
                &clean,
                mode,
            )?
        } else if clean.is_empty() {
            Check::All
        } else if !quoted
            && let Some((func, body)) = clean.split_once(':')
            && !(func.len() == 1 && func.as_bytes()[0].is_ascii_alphabetic())
        {
            match func.to_ascii_lowercase().replace('-', "").as_str() {
                "ext" => {
                    kind = Some(ItemKind::File);
                    pattern(Field::ExtensionList, body, mode)?
                }
                "name" | "filename" => pattern(Field::Name, body, mode)?,
                "parentname" => pattern(Field::ParentName, body, mode)?,
                "dupe" if body.is_empty() || body.eq_ignore_ascii_case("name") => {
                    Check::Duplicate(Duplicate::Name)
                }
                "sizedupe" if body.is_empty() => Check::Duplicate(Duplicate::Size),
                "dmdupe" if body.is_empty() => Check::Duplicate(Duplicate::Modified),
                "dupe" if body.eq_ignore_ascii_case("size") => Check::Duplicate(Duplicate::Size),
                "dupe" if body.eq_ignore_ascii_case("dm") => Check::Duplicate(Duplicate::Modified),
                "empty" if body.is_empty() => {
                    Check::ChildCount(None, Range::parse("0", Scalar::Length, clock)?)
                }
                function @ ("childcount" | "childfilecount" | "childfoldercount") => {
                    let child = match function {
                        "childfilecount" => Some(ItemKind::File),
                        "childfoldercount" => Some(ItemKind::Folder),
                        _ => None,
                    };
                    Check::ChildCount(child, Range::parse(body, Scalar::Length, clock)?)
                }
                function @ ("child" | "childfile" | "childfolder") => {
                    let kind = match function {
                        "childfile" => Some(ItemKind::File),
                        "childfolder" => Some(ItemKind::Folder),
                        _ => None,
                    };
                    let condition = match body.split_once(':') {
                        Some((ext, value)) if ext.eq_ignore_ascii_case("ext") => {
                            pattern(Field::ExtensionList, value, mode)?
                        }
                        None => pattern(Field::Name, body, mode)?,
                        _ => return Err(INVALID),
                    };
                    Check::Child(kind, Box::new(condition))
                }

                "parent" | "infolder" | "nosubfolders" => pattern(
                    Field::Parent,
                    body.replace('/', "\\").trim_end_matches('\\'),
                    mode,
                )?,
                "parents" | "depth" => {
                    Check::Number(Scalar::Depth, Range::parse(body, Scalar::Depth, clock)?)
                }
                "ancestor" | "dirname" => pattern(Field::Ancestor, &body.replace('/', "\\"), mode)?,
                "size" => {
                    let what = if mode.metric {
                        Scalar::MetricSize
                    } else {
                        Scalar::Size
                    };
                    Check::Number(what, Range::parse(body, what, clock)?)
                }
                "len" | "length" => {
                    Check::Number(Scalar::Length, Range::parse(body, Scalar::Length, clock)?)
                }
                "dm" | "date" | "modified" | "datemodified" => Check::Number(
                    Scalar::Modified,
                    Range::parse(body, Scalar::Modified, clock)?,
                ),
                "attrib" | "attributes" | "attr" => {
                    let flags = body.to_ascii_lowercase();
                    if flags.is_empty()
                        || !flags.chars().all(|c| matches!(c, 'h' | 's' | 'd' | 'l'))
                    {
                        return Err(INVALID);
                    }
                    Check::Attributes {
                        hidden: flags.contains('h'),
                        system: flags.contains('s'),
                        folder: flags.contains('d'),
                        link: flags.contains('l'),
                    }
                }
                _ => return Err(INVALID),
            }
        } else {
            let clean = clean.replace('/', "\\");
            let path = mode
                .path
                .unwrap_or_else(|| clean.contains('\\') || clean.as_bytes().get(1) == Some(&b':'));
            let field = if mode.stem {
                Field::Stem
            } else if mode.extension {
                Field::Extension
            } else if path {
                Field::Full
            } else {
                Field::Name
            };
            pattern(field, &clean, mode)?
        };
        Ok(Self { kind, test: check })
    }

    pub fn names_only(&self) -> bool {
        matches!(
            self.test,
            Check::All | Check::Pattern(..) | Check::Number(Scalar::Length, _)
        )
    }

    pub fn path(&self) -> bool {
        matches!(
            self.test,
            Check::Pattern(
                Field::Full | Field::Parent | Field::Ancestor | Field::ParentName,
                ..
            ) | Check::Number(Scalar::Depth, _)
        )
    }

    pub fn children(&self) -> bool {
        matches!(self.test, Check::Child(..) | Check::ChildCount(..))
    }

    pub fn duplicate(&self) -> Option<Duplicate> {
        if let Check::Duplicate(field) = self.test {
            Some(field)
        } else {
            None
        }
    }

    pub fn accepts(&self, item: &Candidate) -> bool {
        let e = item.entry;
        if self.kind.is_some_and(|k| e.kind() != k) {
            return false;
        }
        self.test.accepts(item)
    }
}

impl Check {
    fn accepts(&self, item: &Candidate) -> bool {
        let e = item.entry;
        match self {
            Check::All => true,
            Check::Duplicate(field) => item.duplicates.matches(*field, e.entry(), item.name),
            Check::ChildCount(kind, bounds) => item.children.is_some_and(|rows| {
                let n = rows
                    .iter()
                    .filter(|child| kind.is_none_or(|k| k == child.kind()))
                    .count();
                bounds.contains(n as i128)
            }),
            Check::Child(kind, test) => item.children.is_some_and(|rows| {
                rows.iter().any(|child| {
                    kind.is_none_or(|k| k == child.kind())
                        && test.accepts(&Candidate {
                            entry: super::super::Row::Full(child),
                            name: &super::super::text(child.name.as_ref().unwrap()),
                            children: None,
                            ..*item
                        })
                })
            }),
            Check::Attributes {
                hidden,
                system,
                folder,
                link,
            } => {
                let e = e.entry();
                (!hidden || e.hidden)
                    && (!system || e.system_managed)
                    && (!folder || e.kind() == ItemKind::Folder)
                    && (!link || e.link)
            }
            Check::Number(what, bounds) => match what {
                Scalar::Size | Scalar::MetricSize => e
                    .entry()
                    .logical_bytes
                    .is_some_and(|n| bounds.contains(i128::from(n))),
                Scalar::Modified => e
                    .entry()
                    .modified_unix_ms
                    .is_some_and(|n| bounds.contains(i128::from(n))),
                Scalar::Length => bounds.contains(item.name.chars().count() as i128),
                Scalar::Depth => bounds
                    .contains(item.parent.split('\\').filter(|p| !p.is_empty()).count() as i128),
            },
            Check::Pattern(field, regex, mode) => {
                let text = match field {
                    Field::Name => item.name,
                    Field::Full => item.full,
                    Field::Parent | Field::Ancestor => item.parent,
                    Field::ParentName => item.parent.rsplit('\\').next().unwrap_or_default(),
                    Field::Extension | Field::ExtensionList => {
                        item.name.rsplit_once('.').map_or("", |(_, ext)| ext)
                    }
                    Field::Stem => item
                        .name
                        .rsplit_once('.')
                        .map_or(item.name, |(base, _)| base),
                };
                regex.is_match(&mode.normalized(text))
            }
        }
    }
}
