use crate::{INDEX, NOTES, SETUP, invalid};
use reqwest::{blocking::Client, redirect};
use std::{
    fs::File,
    io::{self, Read},
    path::PathBuf,
    time::Duration,
};

pub trait Assets {
    fn open(&self, name: &str) -> io::Result<Box<dyn Read>>;
}

// Local paths are also used by the publisher and by offline verification.
impl Assets for PathBuf {
    fn open(&self, name: &str) -> io::Result<Box<dyn Read>> {
        Ok(Box::new(File::open(self.join(name))?))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source(Location);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Location {
    Share(PathBuf),
    GitHub(String),
}

impl Source {
    pub fn parse(source: &str) -> io::Result<Self> {
        let source = source.trim();
        if let Some(rest) = source.strip_prefix(r"\\") {
            let mut components = rest.trim_end_matches('\\').split('\\');
            let safe = |s: &str| {
                !s.is_empty()
                    && !matches!(s, "." | "..")
                    && !s.ends_with(['.', ' '])
                    && !s.contains(['/', '?', '*', '<', '>', '"', '|', ':'])
                    && !s.chars().any(char::is_control)
            };
            if components.next().is_some_and(safe)
                && components.next().is_some_and(safe)
                && components.all(safe)
            {
                return Ok(Self(Location::Share(source.into())));
            }
            return Err(invalid());
        }
        let path = source
            .trim_end_matches('/')
            .strip_prefix("https://github.com/")
            .ok_or_else(invalid)?;
        let parts: Vec<_> = path.split('/').collect();
        let [owner, repo, "releases", tail @ ..] = &parts[..] else {
            return Err(invalid());
        };
        if !matches!(tail, [] | ["latest"] | ["latest", "download"])
            || [owner, repo].iter().any(|s| {
                s.is_empty()
                    || matches!(**s, "." | "..")
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            })
        {
            return Err(invalid());
        }
        Ok(Self(Location::GitHub(format!(
            "https://github.com/{owner}/{repo}/releases/latest/download"
        ))))
    }
}

impl Assets for Source {
    fn open(&self, name: &str) -> io::Result<Box<dyn Read>> {
        if !matches!(name, INDEX | NOTES | SETUP) {
            return Err(invalid());
        }
        match &self.0 {
            Location::Share(dir) => dir.open(name),
            Location::GitHub(url) => {
                let response = Client::builder()
                    .https_only(true)
                    .connect_timeout(Duration::from_secs(8))
                    .timeout(Duration::from_secs(if name == SETUP { 180 } else { 20 }))
                    .user_agent("Drift-Updater")
                    .redirect(redirect::Policy::custom(|attempt| {
                        let url = attempt.url();
                        if attempt.previous().len() <= 5
                            && url.scheme() == "https"
                            && url.host_str().is_some_and(|h| {
                                h == "github.com" || h.ends_with(".githubusercontent.com")
                            })
                        {
                            attempt.follow()
                        } else {
                            attempt.stop()
                        }
                    }))
                    .build()
                    .map_err(io::Error::other)?
                    .get(format!("{url}/{name}"))
                    .send()
                    .map_err(io::Error::other)?;
                if response.status() != reqwest::StatusCode::OK {
                    return Err(io::ErrorKind::NotFound.into());
                }
                Ok(Box::new(response))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sources_identify_a_release_directory_and_never_an_executable_or_credentials() {
        let github = Source::parse("https://github.com/a/b/releases").unwrap();
        assert_eq!(
            github,
            Source::parse("https://github.com/a/b/releases/latest/download/").unwrap()
        );
        assert!(Source::parse(r"\\server\팀 공유\Drift").is_ok());
        for value in [
            "",
            r"C:\local",
            r"\\server",
            r"\\?\UNC\server\share",
            r"\\.\pipe\Drift",
            r"\\srv\dir\..\x",
            "http://github.com/a/b/releases",
            "https://github.com@other.net/a/b/releases",
            "https://github.com/a/../releases",
            "https://github.com/a/b/releases?tag=x",
            "https://github.com/a/b/releases/latest/download/setup.exe",
        ] {
            assert!(Source::parse(value).is_err(), "{value}");
        }
    }
}
