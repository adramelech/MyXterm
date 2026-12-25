//! Buckets and "folders" (ListObjectsV2 with `/` as the delimiter).

use crate::client::{Call, Client, Want};
use crate::endpoint::{BucketName, Region};
use crate::error::Error;
use crate::key::{ETag, Prefix, check_segment};
use crate::object::Object;
use crate::xml::Element;
use crate::{encode, time};
use hyper::Method;

/// More pages than this end a listing as `truncated`, however empty they are.
const MAX_PAGES: usize = 2_000;
/// AWS returns at most 10,000 buckets when no page size is asked for.
const MAX_BUCKETS: usize = 10_000;
const MAX_SAMPLES: usize = 5;

/// Entries that exist but can't be shown or addressed (see [`crate::key`]): counted, with a few names as examples.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Skipped {
    pub count: u64,
    /// Escaped and shortened, for a tooltip or a log.
    pub samples: Vec<String>,
}

impl Skipped {
    fn add(&mut self, raw: &[u8]) {
        self.count += 1;
        if self.samples.len() < MAX_SAMPLES {
            let s = myxterm_tlstrust::escape(raw);
            self.samples.push(s.chars().take(120).collect());
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bucket {
    pub name: BucketName,
    /// Seconds since the epoch, if the server said it.
    pub created: Option<i64>,
    /// Few servers say it here.
    pub region: Option<Region>,
}

#[derive(Clone, Debug, Default)]
pub struct Buckets {
    pub buckets: Vec<Bucket>,
    /// Names outside the current naming rules (AWS allowed upper case and `_` until 2018).
    pub skipped: Skipped,
    pub truncated: bool,
}

/// An object in a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    /// Its name in the folder; [`Prefix::file`] makes the key.
    pub name: String,
    /// `None` when the server didn't send a readable size.
    pub size: Option<u64>,
    /// When it was written, seconds since the epoch. S3 keeps no modification time of the original file.
    pub modified: Option<i64>,
    pub etag: Option<ETag>,
    /// `None` is the standard class.
    pub storage_class: Option<String>,
}

/// What [`Client::folder_content`] found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FolderContent {
    /// The folder's own marker object exists.
    pub marker: bool,
    /// Something else is under the folder, at any depth, whether it can be shown or not.
    pub more: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Listing {
    /// Names of the folders; [`Prefix::folder`] makes the prefix. A file and a folder can have the same name.
    pub folders: Vec<String>,
    pub files: Vec<File>,
    /// The folder's own marker object exists (usually zero bytes; one with content is also in `skipped`).
    pub marker: bool,
    pub skipped: Skipped,
    /// There is more than this. Never conclude "not there" from a truncated listing, or from one with `skipped`.
    pub truncated: bool,
}

/// A key as it is in the bucket: undone from `encoding-type=url` if the server says it applied that.
fn raw_key(text: &str, encoded: bool) -> Result<String, Vec<u8>> {
    if !encoded {
        return Ok(text.to_string());
    }
    match encode::url_decode(text) {
        Some(bytes) => String::from_utf8(bytes).map_err(|e| e.into_bytes()),
        None => Err(text.as_bytes().to_vec()),
    }
}

impl Listing {
    fn add_file(&mut self, prefix: &str, e: &Element, encoded: bool) {
        let key = match raw_key(e.text_of("Key"), encoded) {
            Ok(k) => k,
            Err(raw) => return self.skipped.add(&raw),
        };
        if key == prefix && !prefix.is_empty() {
            self.marker = true;
            // Some programs keep data in the marker. It isn't a file of the folder, but it isn't nothing.
            if e.text_of("Size").parse::<u64>().is_ok_and(|n| n > 0) {
                self.skipped.add(key.as_bytes());
            }
            return;
        }
        // A key outside the prefix would be shown in a folder it isn't in.
        match key.strip_prefix(prefix) {
            Some(name) if check_segment(name).is_ok() => self.files.push(File {
                name: name.to_string(),
                size: e.text_of("Size").parse().ok(),
                modified: time::parse_iso8601(e.text_of("LastModified")),
                etag: ETag::parse(e.text_of("ETag")),
                storage_class: Some(e.text_of("StorageClass"))
                    .filter(|c| {
                        !c.is_empty()
                            && *c != "STANDARD"
                            && c.len() <= 40
                            && c.bytes()
                                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                    })
                    .map(str::to_string),
            }),
            _ => self.skipped.add(key.as_bytes()),
        }
    }

    fn add_folder(&mut self, prefix: &str, e: &Element, encoded: bool) {
        let key = match raw_key(e.text_of("Prefix"), encoded) {
            Ok(k) => k,
            Err(raw) => return self.skipped.add(&raw),
        };
        match key.strip_prefix(prefix).and_then(|k| k.strip_suffix('/')) {
            Some(name) if check_segment(name).is_ok() => self.folders.push(name.to_string()),
            _ => self.skipped.add(key.as_bytes()),
        }
    }

    fn len(&self) -> usize {
        self.folders.len()
            + self.files.len()
            + usize::try_from(self.skipped.count).unwrap_or(usize::MAX)
    }
}

impl Client {
    /// The buckets the access key may list. Many keys are limited to one bucket and get [`Error::AccessDenied`]:
    /// the bucket's name then has to be typed.
    pub async fn list_buckets(&self) -> Result<Buckets, Error> {
        let call = Call::new(Method::GET, None, None);
        let doc = self
            .run(&call, Want::Xml("ListAllMyBucketsResult"))
            .await?
            .xml;
        let mut out = Buckets {
            truncated: !doc.text_of("ContinuationToken").is_empty(),
            ..Buckets::default()
        };
        if let Some(list) = doc.child("Buckets") {
            for b in list.all("Bucket") {
                if out.buckets.len() >= MAX_BUCKETS {
                    out.truncated = true;
                    break;
                }
                let name = b.text_of("Name");
                match BucketName::new(name) {
                    Ok(n) => out.buckets.push(Bucket {
                        name: n,
                        created: time::parse_iso8601(b.text_of("CreationDate")),
                        region: Region::new(b.text_of("BucketRegion")).ok(),
                    }),
                    Err(_) => out.skipped.add(name.as_bytes()),
                }
            }
        }
        Ok(out)
    }

    /// Whether the bucket exists and the access key may use it: the sign-in check when buckets can't be listed.
    pub async fn check_bucket(&self, bucket: &BucketName) -> Result<(), Error> {
        let call = Call::new(Method::HEAD, Some(bucket), None);
        match self.run(&call, Want::Head).await {
            Ok(_) => Ok(()),
            Err(Error::NotFound) => Err(Error::NoSuchBucket),
            Err(e) => Err(e),
        }
    }

    /// One folder, without its sub-folders' contents.
    pub async fn list_folder(
        &self,
        bucket: &BucketName,
        folder: &Prefix,
    ) -> Result<Listing, Error> {
        let mut out = Listing::default();
        let mut token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut call = Call::new(Method::GET, Some(bucket), None)
                .query("list-type", "2")
                .query("delimiter", "/")
                .query("encoding-type", "url")
                .query("max-keys", "1000");
            if !folder.is_root() {
                call = call.query("prefix", folder.as_str());
            }
            if let Some(t) = &token {
                call = call.query("continuation-token", t.as_str());
            }
            let doc = self.run(&call, Want::Xml("ListBucketResult")).await?.xml;
            let encoded = doc.text_of("EncodingType") == "url";
            for e in &doc.children {
                match e.name.as_str() {
                    "Contents" | "CommonPrefixes" if out.len() >= self.config().max_entries => {
                        out.truncated = true;
                        return Ok(out);
                    }
                    "Contents" => out.add_file(folder.as_str(), e, encoded),
                    "CommonPrefixes" => out.add_folder(folder.as_str(), e, encoded),
                    _ => {}
                }
            }
            if doc.text_of("IsTruncated") != "true" {
                return Ok(out);
            }
            let next = doc.text_of("NextContinuationToken");
            // "More" without a way to get it, or the same page for ever: an honest "truncated".
            if next.is_empty() || token.as_deref() == Some(next) {
                break;
            }
            token = Some(next.to_string());
        }
        out.truncated = true;
        Ok(out)
    }

    /// Whether the object is in its folder's listing, for access keys that aren't told "not found" by a look.
    pub(crate) async fn is_listed(&self, object: &Object) -> Result<bool, Error> {
        let key = object.key.as_str();
        let call = Call::new(Method::GET, Some(&object.bucket), None)
            .query("list-type", "2")
            .query("delimiter", "/")
            .query("encoding-type", "url")
            .query("max-keys", "1000")
            .query("prefix", key);
        let doc = self.run(&call, Want::Xml("ListBucketResult")).await?.xml;
        let encoded = doc.text_of("EncodingType") == "url";
        let there = doc
            .all("Contents")
            .any(|e| raw_key(e.text_of("Key"), encoded).is_ok_and(|k| k == key));
        // In S3's order the key itself would come first, but not every server sorts.
        if !there && doc.text_of("IsTruncated") == "true" {
            return Err(Error::Protocol("too many names to tell"));
        }
        Ok(there)
    }

    /// What is under `folder`, in one cheap request. Neither: S3 has no such folder.
    pub async fn folder_content(
        &self,
        bucket: &BucketName,
        folder: &Prefix,
    ) -> Result<FolderContent, Error> {
        let mut call = Call::new(Method::GET, Some(bucket), None)
            .query("list-type", "2")
            .query("encoding-type", "url")
            .query("max-keys", "2");
        if !folder.is_root() {
            call = call.query("prefix", folder.as_str());
        }
        let doc = self.run(&call, Want::Xml("ListBucketResult")).await?.xml;
        let encoded = doc.text_of("EncodingType") == "url";
        let mut out = FolderContent {
            marker: false,
            // More pages than keys shown: a server that filters, but there is something.
            more: doc.text_of("IsTruncated") == "true",
        };
        for e in doc.all("Contents") {
            let own = raw_key(e.text_of("Key"), encoded).is_ok_and(|k| k == folder.as_str());
            if own && !folder.is_root() {
                out.marker = true;
            } else {
                out.more = true;
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn entry(tag: &str, text: &str) -> Element {
        Element {
            name: "x".into(),
            text: String::new(),
            children: vec![Element {
                name: tag.into(),
                text: text.into(),
                children: vec![],
            }],
        }
    }

    #[test]
    fn unusable_keys_are_counted_with_escaped_samples() {
        let mut l = Listing::default();
        for k in [
            "a/", "a/ok", "a/", "a/%2E%2E", "a/x%0Ay", "a/%FF", "a/%zz", "other", "a/b%5Cc",
            "a/b/c",
        ] {
            l.add_file("a/", &entry("Key", k), true);
        }
        for p in ["a/sub/", "a//", "a/../", "a/noslash", "b/"] {
            l.add_folder("a/", &entry("Prefix", p), true);
        }
        assert!(l.marker);
        assert_eq!(
            l.files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            ["ok"]
        );
        assert_eq!(l.folders, ["sub"]);
        assert_eq!(l.skipped.count, 7 + 4);
        assert_eq!(l.skipped.samples.len(), MAX_SAMPLES);
        assert_eq!(l.skipped.samples[1], "a/x\\u{a}y");
    }

    #[test]
    fn a_plus_is_a_space_only_when_the_server_encoded() {
        let mut l = Listing::default();
        l.add_file("", &entry("Key", "a+b"), true);
        l.add_file("", &entry("Key", "a+b"), false);
        l.add_file("", &entry("Key", "a%2Bb"), true);
        let names: Vec<_> = l.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["a b", "a+b", "a+b"]);
    }

    proptest! {
        /// Every key of a page is shown, the folder's own marker, or counted.
        #[test]
        fn nothing_is_lost(keys in proptest::collection::vec("[ab/.%+\\\\]{0,6}", 0..20), encoded: bool) {
            let mut l = Listing::default();
            let mut markers = 0;
            for k in &keys {
                let before = l.len();
                l.add_file("a/", &entry("Key", k), encoded);
                markers += usize::from(l.len() == before);
            }
            prop_assert_eq!(l.len() + markers, keys.len());
            prop_assert!(markers == 0 || l.marker);
            prop_assert!(l.files.iter().all(|f| Prefix::new("a").unwrap().file(&f.name).is_ok()));
        }
    }
}
