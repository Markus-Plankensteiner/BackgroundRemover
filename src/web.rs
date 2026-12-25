//! Fetching things from the internet: the models, and pictures dropped from a browser.

use crate::picture::Picture;
use anyhow::{Context, Result, anyhow, bail};
use std::io::Read;
use std::sync::LazyLock;
use std::time::Duration;
use ureq::Agent;

const MAX_PICTURE: u64 = 100 << 20;

pub fn agent() -> &'static Agent {
    static A: LazyLock<Agent> = LazyLock::new(|| {
        use ureq::tls::*;
        Agent::config_builder()
            .tls_config(TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build())
            .user_agent(concat!("Mozilla/5.0 (compatible; BackgroundRemover/", env!("CARGO_PKG_VERSION"), ")"))
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_per_read(Some(Duration::from_secs(30)))
            .build()
            .into()
    });
    &A
}

fn get(url: &str) -> Result<(String, Vec<u8>)> {
    let r = agent()
        .get(url)
        .header("Accept", "image/avif,image/webp,image/png,image/*;q=0.9,text/html;q=0.5")
        .call()
        .map_err(|e| anyhow!("the picture could not be downloaded ({e})"))?;
    let code = r.status().as_u16();
    if code != 200 {
        bail!("the website refused to hand out the picture (error {code}). Try copying it in the browser and pasting it here.");
    }
    let kind = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    let mut data = vec![];
    r.into_body().into_reader().take(MAX_PICTURE + 1).read_to_end(&mut data).context("the download broke off")?;
    if data.len() as u64 > MAX_PICTURE {
        bail!("the picture is too large");
    }
    Ok((kind, data))
}

/// Downloads a picture. A link to a page leads to the picture the page names as its main one.
pub fn picture(url: &str) -> Result<Picture> {
    if let Some(d) = url.strip_prefix("data:") {
        return Picture::decode(&data_url(d).context("the browser handed over a damaged picture")?);
    }
    let (kind, data) = get(url)?;
    if !kind.contains("html") {
        return Picture::decode(&data).context("the link does not lead to a picture");
    }
    let inner = main_picture(&String::from_utf8_lossy(&data)).and_then(|u| join(url, &u)).context("there is no picture behind this link")?;
    Picture::decode(&get(&inner)?.1)
}

/// The part of a "data:" address behind the colon.
fn data_url(s: &str) -> Option<Vec<u8>> {
    let (head, body) = s.split_once(',')?;
    if !head.to_ascii_lowercase().ends_with(";base64") {
        return None;
    }
    let (mut out, mut bits, mut n) = (Vec::with_capacity(body.len() * 3 / 4), 0u32, 0);
    let body = body.replace("%2B", "+").replace("%2F", "/").replace("%3D", "=");
    for c in body.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ if c.is_ascii_whitespace() => continue,
            _ => return None,
        };
        bits = bits << 6 | v as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    Some(out)
}

/// Value of an attribute inside a piece of HTML such as `<img src="...">`.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let low = tag.to_ascii_lowercase();
    let mut from = 0;
    loop {
        let i = from + low[from..].find(name)?;
        from = i + name.len();
        let before = low[..i].chars().last().is_some_and(|c| c.is_whitespace() || c == '"' || c == '\'');
        let rest = tag[from..].trim_start();
        if !before || !rest.starts_with('=') {
            continue;
        }
        let v = rest[1..].trim_start();
        let raw = match v.chars().next()? {
            q @ ('"' | '\'') => v[1..].split(q).next()?,
            _ => v.split(|c: char| c.is_whitespace() || c == '>').next()?,
        };
        return Some(raw.replace("&amp;", "&").replace("&quot;", "\"").replace("&#39;", "'").trim().to_string());
    }
}

fn tags<'a>(html: &'a str, name: &'a str) -> impl Iterator<Item = &'a str> {
    let low = html.to_ascii_lowercase();
    let mut at = 0;
    std::iter::from_fn(move || {
        let i = at + low[at..].find(name)?;
        // A ">" inside quotes does not end the tag.
        let mut quote = None;
        let end = html[i..].char_indices().find(|(_, c)| {
            match quote {
                Some(q) if *c == q => quote = None,
                None if *c == '"' || *c == '\'' => quote = Some(*c),
                None if *c == '>' => return true,
                _ => {}
            }
            false
        });
        let end = i + end.map_or(html.len() - i, |(k, _)| k + 1);
        at = end;
        Some(&html[i..end])
    })
}

/// Address of the picture in HTML that a browser put on the clipboard or into a drag.
pub fn dragged_picture(html: &str) -> Option<String> {
    let base = html.lines().find_map(|l| l.strip_prefix("SourceURL:")).unwrap_or("").trim().to_string();
    tags(html, "<img").find_map(|t| attribute(t, "src")).and_then(|u| join(&base, &u))
}

fn main_picture(html: &str) -> Option<String> {
    ["og:image", "twitter:image"].iter().find_map(|want| {
        tags(html, "<meta").find_map(|t| {
            let key = attribute(t, "property").or_else(|| attribute(t, "name"))?;
            (key == *want || key == format!("{want}:secure_url")).then(|| attribute(t, "content"))?
        })
    })
}

/// Completes an address relative to the page it was found on. Only web addresses and embedded pictures pass.
fn join(base: &str, u: &str) -> Option<String> {
    let low = u.to_ascii_lowercase();
    if is_web(u) || low.starts_with("data:image/") {
        return Some(u.to_string());
    }
    let colon = base.find("://")?;
    if let Some(rest) = u.strip_prefix("//") {
        return is_web(base).then(|| format!("{}://{rest}", &base[..colon]));
    }
    if !is_web(base) || low.split(['/', '?', '#']).next()?.contains(':') {
        return None;
    }
    let host_end = base[colon + 3..].find(['/', '?', '#']).map_or(base.len(), |i| i + colon + 3);
    if u.starts_with('/') {
        return Some(format!("{}{u}", &base[..host_end]));
    }
    let path = base[..base.find(['?', '#']).unwrap_or(base.len())].rfind('/').filter(|i| *i >= host_end);
    Some(match path {
        Some(i) => format!("{}{u}", &base[..=i]),
        None => format!("{}/{u}", &base[..host_end]),
    })
}

pub fn is_web(u: &str) -> bool {
    let l = u.get(..8).unwrap_or(u).to_ascii_lowercase();
    l.starts_with("https://") || l.starts_with("http://")
}

/// A name for the picture, taken from its address.
pub fn name_from(url: &str) -> Option<String> {
    if !is_web(url) {
        return None;
    }
    let path = url.split(['?', '#']).next()?;
    let last = path.rsplit('/').next()?;
    let stem = last.rsplit_once('.').map_or(last, |(s, _)| s);
    let clean = crate::settings::clean_name(&stem.replace("%20", " "));
    (!clean.is_empty() && clean.chars().count() <= 60 && !path.ends_with("://") && path.matches('/').count() > 2).then_some(clean)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_dragged_picture() {
        let h = "Version:0.9\r\nSourceURL:https://a.org/x/page.html?q=1\r\n<html><body><!--StartFragment--><a href=\"/other\"><img data-src=\"no.png\" alt=\"a > b\" src=\"pics/cat.webp?w=1&amp;h=2\"></a>";
        assert_eq!(dragged_picture(h).unwrap(), "https://a.org/x/pics/cat.webp?w=1&h=2");
        assert_eq!(dragged_picture("<IMG SRC='https://b.org/A.PNG'>").unwrap(), "https://b.org/A.PNG");
        assert_eq!(dragged_picture("<img src=x.png>"), None);
        assert_eq!(dragged_picture("<p>text</p>"), None);
    }

    #[test]
    fn joins_addresses() {
        let b = "https://a.org/dir/page?x=/y";
        assert_eq!(join(b, "p.png").unwrap(), "https://a.org/dir/p.png");
        assert_eq!(join(b, "/p.png").unwrap(), "https://a.org/p.png");
        assert_eq!(join(b, "//c.org/p.png").unwrap(), "https://c.org/p.png");
        assert_eq!(join("https://a.org", "p.png").unwrap(), "https://a.org/p.png");
        // A web page must not make the app open local files.
        assert_eq!(join(b, "file:///C:/secret.png"), None);
        assert_eq!(join("file:///C:/x.html", "p.png"), None);
    }

    #[test]
    fn reads_embedded_pictures() {
        assert_eq!(data_url("image/png;base64,aGVsbG8gd29ybGQ=").unwrap(), b"hello world");
        assert_eq!(data_url("image/png;base64,aGk").unwrap(), b"hi");
        assert!(data_url("image/svg+xml,<svg/>").is_none());
    }

    #[test]
    fn finds_the_main_picture_of_a_page() {
        let h = r#"<head><meta name="description" content="x"><meta content="https://a.org/big.jpg" property="og:image"></head>"#;
        assert_eq!(main_picture(h).unwrap(), "https://a.org/big.jpg");
    }

    #[test]
    fn names_come_from_the_address() {
        assert_eq!(name_from("https://a.org/x/red%20car.jpg?w=5").unwrap(), "red car");
        assert_eq!(name_from("https://a.org/"), None);
        assert_eq!(name_from("data:image/png;base64,xx"), None);
    }
}
