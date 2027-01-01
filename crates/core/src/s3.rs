//! Storage that speaks S3: Amazon's own, Cloudflare R2, Backblaze, MinIO and many more.
//!
//! It knows no folders, only objects whose names hold slashes. Yonder shows those as folders, as everyone does. The first
//! part of a path is the bucket.

use crate::config::Storage;
use crate::entry::{Kind, Listing};
use crate::fs::{Fs, Meta, Sink, Space, Ticker};
use crate::place::Source;
use crate::sftp::safe_name;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// Objects larger than this go up in parts. All parts but the last must have one size, and there may be 10,000.
const PART: usize = 16 << 20;
/// The storage copies objects up to this size by itself.
const COPY: u64 = 5 << 30;

/// What signs the questions. Only kept in memory.
#[derive(Clone)]
pub struct Key {
    pub id: String,
    pub secret: Zeroizing<String>,
    /// For keys that only last a few hours
    pub token: Option<String>,
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(…)")
    }
}

/// Takes a key from the file that Amazon's own tools use, `~/.aws/credentials`.
pub fn key_of_profile(profile: &str) -> io::Result<Key> {
    let path = crate::config::home().join(".aws/credentials");
    let text = Zeroizing::new(
        std::fs::read_to_string(&path)
            .map_err(|e| io::Error::new(e.kind(), format!("{} can't be read: {e}", path.display())))?,
    );
    let part = section(&text, profile);
    let get = |name: &str| part.get(name).map(|v| v.to_string());
    match (get("aws_access_key_id"), get("aws_secret_access_key")) {
        (Some(id), Some(secret)) => Ok(Key { id, secret: Zeroizing::new(secret), token: get("aws_session_token") }),
        _ => Err(io::Error::new(io::ErrorKind::NotFound, format!("{} has no keys for “{profile}”", path.display()))),
    }
}

/// The names of the profiles in that file.
pub fn profiles() -> Vec<String> {
    let text = std::fs::read_to_string(crate::config::home().join(".aws/credentials")).unwrap_or_default();
    let name = |l: &str| Some(l.trim().strip_prefix('[')?.strip_suffix(']')?.trim().to_string());
    text.lines().filter_map(name).collect()
}

fn section<'a>(text: &'a str, name: &str) -> BTreeMap<&'a str, &'a str> {
    let mut inside = false;
    let mut found = BTreeMap::new();
    for line in text.lines().map(str::trim).filter(|l| !l.starts_with(['#', ';'])) {
        if let Some(title) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            inside = title.trim() == name;
        } else if inside && let Some((key, value)) = line.split_once('=') {
            found.insert(key.trim(), value.trim());
        }
    }
    found
}

pub struct S3 {
    source: Source,
    agent: ureq::Agent,
    /// `https://host`, without a slash at the end
    endpoint: String,
    host: String,
    region: String,
    /// The one bucket this key may see, if it can't list them
    bucket: Option<String>,
    key: Key,
    latency: AtomicU64,
}

struct Answer {
    status: u16,
    headers: ureq::http::HeaderMap,
    body: ureq::Body,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }

    fn text(mut self) -> io::Result<String> {
        self.body.with_config().limit(32 << 20).read_to_string().map_err(io::Error::other)
    }
}

fn region_of(storage: &Storage) -> String {
    if storage.region.is_empty() { "us-east-1".into() } else { storage.region.clone() }
}

fn endpoint_of(storage: &Storage) -> String {
    match storage.endpoint.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
        Some(e) if e.contains("://") => e.trim_end_matches('/').to_string(),
        Some(e) => format!("https://{}", e.trim_end_matches('/')),
        None => format!("https://s3.{}.amazonaws.com", region_of(storage)),
    }
}

/// Where to knock to see whether a storage is there
pub fn address_of(storage: &Storage) -> Option<(String, u16)> {
    let uri: ureq::http::Uri = endpoint_of(storage).parse().ok()?;
    let usual = if uri.scheme_str() == Some("http") { 80 } else { 443 };
    let host = uri.host()?.trim_matches(['[', ']']).to_string();
    Some((host, uri.port_u16().unwrap_or(usual)))
}

impl S3 {
    pub fn connect(storage: &Storage, key: Key) -> io::Result<Self> {
        let (region, endpoint) = (region_of(storage), endpoint_of(storage));
        let bad = || io::Error::new(io::ErrorKind::InvalidInput, format!("{endpoint} isn't an address Yonder can use"));
        let uri: ureq::http::Uri = endpoint.parse().map_err(|_| bad())?;
        let host = uri.authority().ok_or_else(bad)?.as_str().to_string();
        let safe = uri.scheme_str() == Some("https")
            || uri.host().is_some_and(|h| ["localhost", "127.0.0.1", "[::1]"].contains(&h));
        if !safe || !uri.path().trim_matches('/').is_empty() || host.contains('@') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{endpoint} isn't an address Yonder can use. It has to be https:// and the host, nothing more."
                ),
            ));
        }
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            .user_agent("yonder")
            .build()
            .into();
        let this = Self {
            source: Source::s3(&storage.name),
            agent,
            endpoint,
            host,
            region,
            bucket: storage.bucket.clone().filter(|b| !b.is_empty()),
            key,
            latency: AtomicU64::new(0),
        };
        // Says at once whether the address and the key are right.
        match &this.bucket {
            Some(bucket) => _ = this.page(bucket, "", Some("/"), 1, None)?,
            None => _ = this.buckets()?,
        }
        Ok(this)
    }

    /// Asks once. `path` is `/bucket/key`, as it is, without any encoding.
    fn ask(
        &self,
        method: &str,
        path: &str,
        query: &[(&str, &str)],
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Answer, (bool, io::Error)> {
        let now =
            jiff::Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::UTC).strftime("%Y%m%dT%H%M%SZ").to_string();
        let hash = hex(&Sha256::digest(body));
        let mut signed: BTreeMap<String, String> = BTreeMap::new();
        signed.insert("host".into(), self.host.clone());
        signed.insert("x-amz-content-sha256".into(), hash.clone());
        signed.insert("x-amz-date".into(), now.clone());
        if let Some(token) = &self.key.token {
            signed.insert("x-amz-security-token".into(), token.clone());
        }
        for (name, value) in headers {
            signed.insert(name.to_string(), value.to_string());
        }
        let mut pairs: Vec<(String, String)> =
            query.iter().map(|(k, v)| (encode(k, false), encode(v, false))).collect();
        pairs.sort();
        let query: Vec<String> = pairs.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let query = query.join("&");
        let path = encode(path, true);
        let authorization = authorization(&self.key, &self.region, method, &path, &query, &signed, &hash, &now);

        let mark = if query.is_empty() { "" } else { "?" };
        let mut request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}{path}{mark}{query}", self.endpoint))
            .header("authorization", authorization);
        for (name, value) in signed.iter().filter(|(n, _)| *n != "host") {
            request = request.header(name, value);
        }
        let send = |e: ureq::Error| (true, self.unreachable(&e));
        let bad = |e: ureq::http::Error| (false, io::Error::new(io::ErrorKind::InvalidInput, e.to_string()));
        let start = Instant::now();
        let answer = if matches!(method, "PUT" | "POST") {
            self.agent.run(request.body(body).map_err(bad)?).map_err(send)?
        } else {
            self.agent.run(request.body(()).map_err(bad)?).map_err(send)?
        };
        self.latency.store(start.elapsed().as_micros() as u64, Relaxed);
        let (parts, body) = answer.into_parts();
        Ok(Answer { status: parts.status.as_u16(), headers: parts.headers, body })
    }

    fn unreachable(&self, e: &ureq::Error) -> io::Error {
        let kind = match e {
            ureq::Error::Timeout(_) => io::ErrorKind::TimedOut,
            _ => io::ErrorKind::ConnectionAborted,
        };
        let why = match e {
            ureq::Error::HostNotFound => "its address wasn't found".to_string(),
            ureq::Error::Timeout(_) => "it didn't answer in time".to_string(),
            e => e.to_string(),
        };
        io::Error::new(kind, format!("{}: {why}", self.source.label()))
    }

    /// Asks, tries again if the storage is busy or the connection broke, and turns refusals into errors.
    fn call(
        &self,
        method: &str,
        path: &str,
        query: &[(&str, &str)],
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> io::Result<Answer> {
        // After a break, nobody knows whether a new object was made. Trying again would then find it "already there".
        let careful = headers.iter().any(|(n, _)| *n == "if-none-match");
        for attempt in 0u32.. {
            let last = attempt == 3;
            match self.ask(method, path, query, headers, body) {
                Ok(answer) if answer.status < 300 => return Ok(answer),
                Ok(answer) if matches!(answer.status, 429 | 500 | 502 | 503 | 504) && !last => {}
                Ok(answer) => return Err(self.refusal(path, answer)),
                Err((again, _)) if again && !careful && !last => {}
                Err((_, e)) => return Err(e),
            }
            std::thread::sleep(Duration::from_millis(200 << attempt));
        }
        unreachable!()
    }

    fn refusal(&self, path: &str, answer: Answer) -> io::Error {
        let (status, region) = (answer.status, answer.header("x-amz-bucket-region").map(str::to_string));
        let text = answer.text().unwrap_or_default();
        let (code, message) = (first(&text, "Code"), first(&text, "Message"));
        let bucket = split(Path::new(path)).0;
        let (kind, text) = match (status, code.as_deref().unwrap_or("")) {
            (_, "InvalidAccessKeyId" | "SignatureDoesNotMatch" | "InvalidToken" | "ExpiredToken") | (401, _) => (
                io::ErrorKind::PermissionDenied,
                format!("{} didn't accept the key. Check it in the settings.", self.source.label()),
            ),
            (_, "RequestTimeTooSkewed") => {
                (io::ErrorKind::Other, "This computer's clock is wrong, so the storage refuses to answer".into())
            }
            (404, "NoSuchBucket") => (io::ErrorKind::NotFound, format!("There is no bucket “{bucket}”")),
            (404, _) => (io::ErrorKind::NotFound, "No such file or folder in the storage".into()),
            (403, _) => (io::ErrorKind::PermissionDenied, "The storage refused permission for this key".into()),
            (409 | 412, _) => (io::ErrorKind::AlreadyExists, "Something with this name is already there".into()),
            (301 | 307 | 400, _) if region.as_ref().is_some_and(|r| *r != self.region) => (
                io::ErrorKind::Other,
                format!("The bucket “{bucket}” is in the region {}. Set that in the settings.", region.unwrap()),
            ),
            _ => (
                io::ErrorKind::Other,
                match message.or(code) {
                    Some(text) => format!("{}: {text}", self.source.label()),
                    None => format!("{} answered with an error ({status})", self.source.label()),
                },
            ),
        };
        io::Error::new(kind, text)
    }

    fn buckets(&self) -> io::Result<Vec<(String, i64)>> {
        let text = self.call("GET", "/", &[], &[], b"")?.text()?;
        Ok(all(&text, "Bucket")
            .into_iter()
            .filter_map(|b| Some((first(b, "Name")?, date(&first(b, "CreationDate").unwrap_or_default()))))
            .collect())
    }

    /// One page of up to a thousand names that start with `prefix`.
    fn page(
        &self,
        bucket: &str,
        prefix: &str,
        delimiter: Option<&str>,
        most: usize,
        next: Option<&str>,
    ) -> io::Result<Page> {
        let most = most.to_string();
        let mut query =
            vec![("list-type", "2"), ("encoding-type", "url"), ("prefix", prefix), ("max-keys", most.as_str())];
        query.extend(delimiter.map(|d| ("delimiter", d)));
        query.extend(next.map(|n| ("continuation-token", n)));
        let text = self.call("GET", &format!("/{bucket}"), &query, &[], b"")?.text()?;
        Ok(read_page(&text))
    }

    /// Goes through everything that starts with `prefix`.
    fn each_page(
        &self,
        bucket: &str,
        prefix: &str,
        delimiter: Option<&str>,
        mut each: impl FnMut(Page) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut next: Option<String> = None;
        loop {
            let mut page = self.page(bucket, prefix, delimiter, 1000, next.as_deref())?;
            let more = page.next.take();
            each(page)?;
            // One that keeps sending the same page would never end.
            if more.is_none() || more == next {
                return Ok(());
            }
            next = more;
        }
    }

    fn head(&self, path: &str) -> io::Result<Meta> {
        let answer = self.call("HEAD", path, &[], &[], b"")?;
        let size = answer.header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
        let modified = answer.header("last-modified").and_then(http_date).unwrap_or(0);
        Ok(Meta { kind: Kind::File, size, modified, mode: 0, uid: u32::MAX, gid: u32::MAX })
    }

    fn put(&self, path: &str, body: &[u8], new: bool) -> io::Result<()> {
        let headers: &[(&str, &str)] = if new { &[("if-none-match", "*")] } else { &[] };
        self.call("PUT", path, &[], headers, body).map(drop)
    }

    fn copy(&self, from: &str, to: &str) -> io::Result<()> {
        let text = self.call("PUT", to, &[], &[("x-amz-copy-source", &encode(from, true))], b"")?.text()?;
        // A copy can fail after it has said that all is well.
        match first(&text, "Code") {
            Some(_) if text.contains("<Error>") => {
                Err(io::Error::other(first(&text, "Message").unwrap_or_else(|| "The storage couldn't copy it".into())))
            }
            _ => Ok(()),
        }
    }

    fn delete(&self, path: &str) -> io::Result<()> {
        self.call("DELETE", path, &[], &[], b"").map(drop)
    }

    fn is_free(&self, path: &Path) -> io::Result<()> {
        match self.stat(path, false) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
            Ok(_) => Err(io::Error::new(io::ErrorKind::AlreadyExists, "Something with this name is already there")),
        }
    }

    fn sink(&self, path: &Path, new: bool) -> io::Result<Box<dyn Sink>> {
        let (bucket, key) = split(path);
        if key.is_empty() {
            return Err(outside());
        }
        Ok(Box::new(Writer {
            to: self.again(),
            path: format!("/{bucket}/{key}"),
            new,
            buffer: Vec::new(),
            upload: None,
            parts: Vec::new(),
        }))
    }

    /// The same storage, for something that lives on by itself.
    fn again(&self) -> Self {
        Self {
            source: self.source.clone(),
            agent: self.agent.clone(),
            endpoint: self.endpoint.clone(),
            host: self.host.clone(),
            region: self.region.clone(),
            bucket: self.bucket.clone(),
            key: self.key.clone(),
            latency: AtomicU64::new(0),
        }
    }
}

fn outside() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Files go into a bucket. Buckets themselves are made and removed at the storage's own website.",
    )
}

/// `/bucket/a/b` into its bucket and the key `a/b`
fn split(path: &Path) -> (String, String) {
    let text = path.to_string_lossy();
    let text = text.trim_start_matches('/');
    match text.split_once('/') {
        Some((bucket, key)) => (bucket.to_string(), key.trim_end_matches('/').to_string()),
        None => (text.to_string(), String::new()),
    }
}

#[derive(Default, Debug, PartialEq)]
struct Page {
    /// Key, size and date
    objects: Vec<(String, u64, i64)>,
    prefixes: Vec<String>,
    next: Option<String>,
}

fn read_page(text: &str) -> Page {
    let encoded = first(text, "EncodingType").is_some_and(|e| e == "url");
    let name = |text: String| if encoded { decode(&text) } else { text };
    let object = |part: &str| {
        let size = first(part, "Size").and_then(|s| s.parse().ok()).unwrap_or(0);
        Some((name(first(part, "Key")?), size, date(&first(part, "LastModified").unwrap_or_default())))
    };
    let more = first(text, "IsTruncated").is_some_and(|t| t == "true");
    Page {
        objects: all(text, "Contents").into_iter().filter_map(object).collect(),
        prefixes: all(text, "CommonPrefixes").into_iter().filter_map(|p| first(p, "Prefix")).map(name).collect(),
        next: first(text, "NextContinuationToken").filter(|_| more),
    }
}

// ---- The little of XML that the answers need. They never nest an element in one of the same name.

/// What is inside each `<name>…</name>`.
fn all<'a>(text: &'a str, name: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{name}"), format!("</{name}>"));
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(&open) {
        let after = &rest[at + open.len()..];
        // `<Key` also starts `<KeyCount>`.
        if !after.starts_with(['>', ' ']) {
            rest = after;
            continue;
        }
        let Some(start) = after.find('>') else { break };
        let Some(end) = after.find(&close) else { break };
        if start < end {
            found.push(&after[start + 1..end]);
        }
        rest = &after[end + close.len()..];
    }
    found
}

fn first(text: &str, name: &str) -> Option<String> {
    all(text, name).first().map(|t| unescape(t))
}

fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.find(';').unwrap_or(0);
        let c = match rest.get(1..end).unwrap_or("") {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            n => n
                .strip_prefix("#x")
                .map(|h| u32::from_str_radix(h, 16))
                .or_else(|| n.strip_prefix('#').map(str::parse))
                .and_then(Result::ok)
                .and_then(char::from_u32),
        };
        match c {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn date(text: &str) -> i64 {
    text.parse::<jiff::Timestamp>().map_or(0, |t| t.as_second())
}

/// `Wed, 30 Dec 2026 10:00:00 GMT`
fn http_date(text: &str) -> Option<i64> {
    let time = jiff::civil::DateTime::strptime("%a, %d %b %Y %H:%M:%S GMT", text).ok()?;
    Some(time.to_zoned_datetime(jiff::tz::TimeZone::UTC).ok()?.timestamp().as_second())
}

// ---- Signing: AWS Signature Version 4

/// Leaves only what never needs encoding, which is what the signature asks for.
fn encode(text: &str, path: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b'/' if path => out.push('/'),
            b => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Names in a listing come encoded, with `+` for a space.
fn decode(text: &str) -> String {
    crate::place::percent_decode(&text.replace('+', " "))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn mac(key: &[u8], text: &str) -> Zeroizing<Vec<u8>> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("any length will do");
    mac.update(text.as_bytes());
    Zeroizing::new(mac.finalize().into_bytes().to_vec())
}

#[allow(clippy::too_many_arguments)]
fn authorization(
    key: &Key,
    region: &str,
    method: &str,
    path: &str,
    query: &str,
    headers: &BTreeMap<String, String>,
    hash: &str,
    now: &str,
) -> String {
    let names: Vec<&str> = headers.keys().map(String::as_str).collect();
    let names = names.join(";");
    let lines: String = headers.iter().map(|(k, v)| format!("{k}:{}\n", v.trim())).collect();
    let request = format!("{method}\n{path}\n{query}\n{lines}\n{names}\n{hash}");
    let day = &now[..8];
    let scope = format!("{day}/{region}/s3/aws4_request");
    let text = format!("AWS4-HMAC-SHA256\n{now}\n{scope}\n{}", hex(&Sha256::digest(request.as_bytes())));
    let start = Zeroizing::new(format!("AWS4{}", *key.secret));
    let signer = mac(&mac(&mac(&mac(start.as_bytes(), day), region), "s3"), "aws4_request");
    let signature = hex(&mac(&signer, &text));
    format!("AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={signature}", key.id)
}

/// Sends an object, in parts if it is large. Until the last word, nobody else sees any of it.
struct Writer {
    to: S3,
    path: String,
    new: bool,
    buffer: Vec<u8>,
    upload: Option<String>,
    parts: Vec<String>,
}

impl Writer {
    fn send(&mut self, end: usize) -> io::Result<()> {
        if self.upload.is_none() {
            let text = self.to.call("POST", &self.path, &[("uploads", "")], &[], b"")?.text()?;
            self.upload = Some(first(&text, "UploadId").ok_or_else(|| io::Error::other("The storage didn't start"))?);
        }
        let (id, number) = (self.upload.clone().unwrap(), (self.parts.len() + 1).to_string());
        if self.parts.len() == 10_000 {
            return Err(io::Error::new(io::ErrorKind::FileTooLarge, "This is too large for the storage"));
        }
        let query = [("partNumber", number.as_str()), ("uploadId", id.as_str())];
        let answer = self.to.call("PUT", &self.path, &query, &[], &self.buffer[..end])?;
        let tag = answer.header("etag").ok_or_else(|| io::Error::other("The storage lost a part"))?;
        self.parts.push(tag.to_string());
        self.buffer.drain(..end);
        Ok(())
    }
}

impl Sink for Writer {
    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        self.buffer.extend_from_slice(data);
        // Keeps the last part back, because only that one may be smaller.
        while self.buffer.len() > PART {
            self.send(PART)?;
        }
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> io::Result<()> {
        if self.upload.is_none() {
            return self.to.put(&self.path, &self.buffer, self.new);
        }
        if !self.buffer.is_empty() {
            self.send(self.buffer.len())?;
        }
        let part = |(i, tag): (usize, &String)| {
            format!("<Part><PartNumber>{}</PartNumber><ETag>{}</ETag></Part>", i + 1, escape(tag))
        };
        let parts: String = self.parts.iter().enumerate().map(part).collect();
        let body = format!("<CompleteMultipartUpload>{parts}</CompleteMultipartUpload>");
        let id = self.upload.clone().unwrap();
        let headers: &[(&str, &str)] = if self.new { &[("if-none-match", "*")] } else { &[] };
        let text = self.to.call("POST", &self.path, &[("uploadId", &id)], headers, body.as_bytes())?.text()?;
        if text.contains("<Error>") {
            let why = first(&text, "Message").unwrap_or_else(|| "The storage couldn't put the parts together".into());
            return Err(io::Error::other(why));
        }
        self.upload = None;
        Ok(())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        // Parts that are left behind can't be seen, but cost money.
        if let Some(id) = self.upload.take() {
            let _ = self.to.call("DELETE", &self.path, &[("uploadId", &id)], &[], b"");
        }
    }
}

const FOLDER: Meta = Meta { kind: Kind::Dir, size: 0, modified: 0, mode: 0, uid: u32::MAX, gid: u32::MAX };

impl Fs for S3 {
    fn source(&self) -> &Source {
        &self.source
    }

    fn home(&self) -> PathBuf {
        match &self.bucket {
            Some(bucket) => PathBuf::from(format!("/{bucket}")),
            None => "/".into(),
        }
    }

    fn list(&self, dir: &Path) -> io::Result<Listing> {
        let (bucket, key) = split(dir);
        let mut listing = Listing::default();
        if bucket.is_empty() {
            let buckets = match &self.bucket {
                Some(bucket) => vec![(bucket.clone(), 0)],
                None => self.buckets()?,
            };
            for (name, made) in buckets {
                if let Some(name) = safe_name(name.as_bytes()) {
                    listing.push(&name, Kind::Dir, 0, made);
                }
            }
            return Ok(listing);
        }
        let prefix = if key.is_empty() { String::new() } else { format!("{key}/") };
        let mut found = key.is_empty();
        self.each_page(&bucket, &prefix, Some("/"), |page| {
            found |= !page.objects.is_empty() || !page.prefixes.is_empty();
            let mut dirs = std::collections::HashSet::new();
            for full in &page.prefixes {
                let name = full.strip_prefix(&prefix).unwrap_or(full).trim_end_matches('/');
                if let Some(safe) = safe_name(name.as_bytes()) {
                    dirs.insert(name.to_string());
                    listing.push(&safe, Kind::Dir, 0, 0);
                }
            }
            for (full, size, modified) in &page.objects {
                let name = full.strip_prefix(&prefix).unwrap_or(full);
                // An object of the folder's own name marks a folder that would be empty otherwise.
                if let Some(safe) = safe_name(name.as_bytes()).filter(|_| !dirs.contains(name)) {
                    listing.push(&safe, Kind::File, *size, *modified);
                }
            }
            Ok(())
        })?;
        if !found {
            return Err(io::Error::new(io::ErrorKind::NotFound, "No such folder in the storage"));
        }
        Ok(listing)
    }

    fn stat(&self, path: &Path, _: bool) -> io::Result<Meta> {
        let (bucket, key) = split(path);
        if key.is_empty() {
            if !bucket.is_empty() {
                self.page(&bucket, "", Some("/"), 1, None)?;
            }
            return Ok(FOLDER);
        }
        match self.head(&format!("/{bucket}/{key}")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let page = self.page(&bucket, &format!("{key}/"), None, 1, None)?;
                if page.objects.is_empty() { Err(e) } else { Ok(FOLDER) }
            }
            other => other,
        }
    }

    fn read_link(&self, _: &Path) -> io::Result<PathBuf> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "This storage has no links"))
    }

    fn canonical(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(path.to_path_buf())
    }

    fn space(&self, _: &Path) -> io::Result<Space> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn read_range(&self, path: &Path, at: u64, len: usize) -> io::Result<Vec<u8>> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let (bucket, key) = split(path);
        let range = format!("bytes={at}-{}", at + len as u64 - 1);
        let answer = match self.ask("GET", &format!("/{bucket}/{key}"), &[], &[("range", &range)], b"") {
            // Nothing there from this point on
            Ok(answer) if answer.status == 416 => return Ok(Vec::new()),
            Ok(answer) if answer.status < 300 => answer,
            _ => self.call("GET", &format!("/{bucket}/{key}"), &[], &[("range", &range)], b"")?,
        };
        let whole = answer.status == 200;
        let mut data = Vec::new();
        let mut reader = answer.body.into_reader();
        if whole && at > 0 {
            // One that knows no ranges sends everything.
            io::copy(&mut reader.by_ref().take(at), &mut io::sink())?;
        }
        reader.take(len as u64).read_to_end(&mut data)?;
        Ok(data)
    }

    fn reader_at(&self, path: &Path, at: u64) -> io::Result<Box<dyn Read + Send>> {
        let (bucket, key) = split(path);
        let range = format!("bytes={at}-");
        let headers: &[(&str, &str)] = if at == 0 { &[] } else { &[("range", &range)] };
        let answer = self.call("GET", &format!("/{bucket}/{key}"), &[], headers, b"")?;
        let size = answer.header("content-length").and_then(|v| v.parse().ok());
        if at > 0 && answer.status != 206 {
            return Err(io::ErrorKind::Unsupported.into());
        }
        Ok(Box::new(Whole { inner: Box::new(answer.body.into_reader()), left: size }))
    }

    fn make_dir(&self, path: &Path) -> io::Result<()> {
        let (bucket, key) = split(path);
        if key.is_empty() {
            return Err(outside());
        }
        self.is_free(path)?;
        self.put(&format!("/{bucket}/{key}/"), b"", true)
    }

    fn writer(&self, path: &Path, _: u32) -> io::Result<Box<dyn Sink>> {
        self.is_free(path)?;
        self.sink(path, true)
    }

    fn overwrite(&self, path: &Path) -> io::Result<Box<dyn Sink>> {
        self.sink(path, false)
    }

    fn make_link(&self, _: &Path, _: &Path) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "This storage has no links"))
    }

    fn rename(&self, from: &Path, to: &Path, replace: bool) -> io::Result<()> {
        let ((a, old), (b, new)) = (split(from), split(to));
        if old.is_empty() || new.is_empty() {
            return Err(outside());
        }
        if !replace {
            self.is_free(to)?;
        }
        let meta = self.stat(from, false)?;
        if meta.kind == Kind::File {
            if meta.size > COPY {
                return Err(io::Error::new(io::ErrorKind::CrossesDevices, "Too large to be renamed in one step"));
            }
            self.copy(&format!("/{a}/{old}"), &format!("/{b}/{new}"))?;
            return self.delete(&format!("/{a}/{old}"));
        }
        if a == b && format!("{new}/").starts_with(&format!("{old}/")) {
            return Err(io::Error::other("A folder can't be moved into itself"));
        }
        // A folder is only the start of many names, so each object is copied. Nothing is removed before all are there.
        let mut keys = Vec::new();
        self.each_page(&a, &format!("{old}/"), None, |page| {
            keys.extend(page.objects.into_iter().map(|(key, size, _)| (key, size)));
            Ok(())
        })?;
        if keys.iter().any(|(_, size)| *size > COPY) {
            return Err(io::Error::new(io::ErrorKind::CrossesDevices, "Too large to be renamed in one step"));
        }
        let target = |key: &str| format!("/{b}/{new}{}", &key[old.len()..]);
        together(&keys, |(key, _)| self.copy(&format!("/{a}/{key}"), &target(key)))?;
        together(&keys, |(key, _)| self.delete(&format!("/{a}/{key}")))
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        let (bucket, key) = split(path);
        if key.is_empty() {
            return Err(outside());
        }
        self.delete(&format!("/{bucket}/{key}"))
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        let (bucket, key) = split(path);
        if key.is_empty() {
            return Err(outside());
        }
        let page = self.page(&bucket, &format!("{key}/"), None, 2, None)?;
        if page.objects.iter().any(|(k, ..)| *k != format!("{key}/")) {
            return Err(io::Error::new(io::ErrorKind::DirectoryNotEmpty, "The folder isn't empty"));
        }
        // Without its marker, a folder is gone as soon as nothing is in it.
        if page.objects.is_empty() { Ok(()) } else { self.delete(&format!("/{bucket}/{key}/")) }
    }

    // Objects have neither permissions nor a date that can be set.
    fn set_mode(&self, _: &Path, _: u32) -> io::Result<()> {
        Ok(())
    }

    fn set_modified(&self, _: &Path, _: i64) -> io::Result<()> {
        Ok(())
    }

    fn copy_file(&self, from: &Path, to: &Path, ticker: &Ticker) -> Option<io::Result<()>> {
        let ((a, old), (b, new)) = (split(from), split(to));
        let size = match self.stat(from, false) {
            Ok(meta) if meta.size > COPY => return None,
            Ok(meta) => meta.size,
            Err(e) => return Some(Err(e)),
        };
        Some((|| {
            ticker.check()?;
            self.is_free(to)?;
            self.copy(&format!("/{a}/{old}"), &format!("/{b}/{new}"))?;
            ticker.add(size)
        })())
    }

    fn latency(&self) -> Option<Duration> {
        Some(Duration::from_micros(self.latency.load(Relaxed)))
    }

    fn parallel(&self) -> usize {
        16
    }
}

/// Runs `work` for all of them, sixteen at a time, and gives the first error.
fn together<T: Sync>(items: &[T], work: impl Fn(&T) -> io::Result<()> + Sync) -> io::Result<()> {
    let (next, problem) = (std::sync::atomic::AtomicUsize::new(0), parking_lot::Mutex::new(None));
    std::thread::scope(|scope| {
        for _ in 0..items.len().min(16) {
            scope.spawn(|| {
                while let Some(item) = items.get(next.fetch_add(1, Relaxed)) {
                    if problem.lock().is_some() {
                        return;
                    }
                    if let Err(e) = work(item) {
                        problem.lock().get_or_insert(e);
                    }
                }
            });
        }
    });
    problem.into_inner().map_or(Ok(()), Err)
}

/// Notices when a connection ends before everything has arrived.
struct Whole {
    inner: Box<dyn Read + Send>,
    left: Option<u64>,
}

impl Read for Whole {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buffer).map_err(|e| io::Error::new(io::ErrorKind::ConnectionAborted, e.to_string()))?;
        if let Some(left) = &mut self.left {
            if n == 0 && *left > 0 && !buffer.is_empty() {
                return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "The storage stopped in the middle"));
            }
            *left = left.saturating_sub(n as u64);
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_as_amazon_does() {
        // The example from Amazon's own documentation, with its made-up key.
        let key = Key {
            id: "AKIAIOSFODNN7EXAMPLE".into(),
            secret: Zeroizing::new("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into()),
            token: None,
        };
        let hash = hex(&Sha256::digest(b""));
        let headers: BTreeMap<String, String> = [
            ("host", "examplebucket.s3.amazonaws.com"),
            ("range", "bytes=0-9"),
            ("x-amz-content-sha256", &hash),
            ("x-amz-date", "20130524T000000Z"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into();
        let line = authorization(&key, "us-east-1", "GET", "/test.txt", "", &headers, &hash, "20130524T000000Z");
        assert_eq!(
            line,
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, \
             SignedHeaders=host;range;x-amz-content-sha256;x-amz-date, \
             Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
        assert_eq!(format!("{key:?}"), "Key(…)");
    }

    #[test]
    fn reads_answers() {
        let page = read_page(
            "<?xml version=\"1.0\"?><ListBucketResult xmlns=\"x\"><Name>b</Name><KeyCount>2</KeyCount>\
             <EncodingType>url</EncodingType><IsTruncated>true</IsTruncated>\
             <Contents><Key>a+b/%C3%A9.txt</Key><LastModified>2026-01-02T03:04:05.000Z</LastModified><Size>12</Size></Contents>\
             <Contents><Key>x</Key></Contents><CommonPrefixes><Prefix>dir/</Prefix></CommonPrefixes>\
             <NextContinuationToken>t&amp;&#x41;&bad;</NextContinuationToken></ListBucketResult>",
        );
        assert_eq!(page.objects, [("a b/é.txt".to_string(), 12, 1767323045), ("x".to_string(), 0, 0)]);
        assert_eq!((page.prefixes, page.next), (vec!["dir/".to_string()], Some("t&A&bad;".to_string())));
        assert_eq!(read_page("<Contents><Key>cut off"), Page::default());
        assert_eq!(http_date("Fri, 02 Jan 2026 03:04:05 GMT"), Some(1767323045));
        assert_eq!(split(Path::new("/b/a/c/")), ("b".into(), "a/c".into()));
        assert_eq!(split(Path::new("/b")), ("b".into(), String::new()));
    }

    #[test]
    fn keys_from_a_file() {
        let text =
            "[default]\naws_access_key_id = A\n# x = y\n[ other ]\naws_access_key_id=B\naws_secret_access_key = s=1\n";
        assert_eq!(section(text, "default").get("aws_access_key_id"), Some(&"A"));
        assert_eq!(section(text, "other").get("aws_secret_access_key"), Some(&"s=1"));
        assert!(section(text, "none").is_empty());
    }

    #[test]
    fn only_safe_addresses() {
        let try_it = |endpoint: &str| {
            let storage = Storage { name: "x".into(), endpoint: Some(endpoint.into()), ..Default::default() };
            let key = Key { id: "a".into(), secret: Zeroizing::new("b".into()), token: None };
            S3::connect(&storage, key).err().unwrap().to_string()
        };
        // A key's signature must not cross a network in the open, nor go to a folder on some website.
        for bad in
            ["http://storage.example", "https://storage.example/folder", "https://a:b@storage.example", "ftp://x"]
        {
            assert!(try_it(bad).contains("isn't an address"), "{bad}");
        }
    }
}
