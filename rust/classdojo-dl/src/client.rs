//! HTTP access to home.classdojo.com: session handling and the story feed.

use std::{
    collections::HashSet,
    fs,
    io::{BufReader, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use reqwest::StatusCode;
use reqwest_cookie_store::{CookieStore, CookieStoreMutex};
use serde::Deserialize;
use serde_json::json;
use url::Url;

use crate::{
    download::{ATTEMPTS, backoff, retryable_status},
    feed::FeedPage,
    plan::{self, DateRange, PageSelection},
};

const BASE: &str = "https://home.classdojo.com";
const USER_AGENT: &str = concat!("classdojo-dl/", env!("CARGO_PKG_VERSION"));

pub struct Credentials {
    pub email: String,
    pub password: String,
}

/// Asks the person for things only they know; errors when it cannot ask.
pub trait Prompter {
    fn credentials(&self) -> Result<Credentials>;
    fn one_time_code(&self) -> Result<String>;
}

pub struct Client {
    http: reqwest::Client,
    jar: Arc<CookieStoreMutex>,
    session_file: PathBuf,
}

impl Client {
    /// Builds a client whose cookie jar is loaded from `session_file`, if any.
    pub fn new(session_file: PathBuf) -> Result<Self> {
        let store = load_cookies(&session_file)?;
        let jar = Arc::new(CookieStoreMutex::new(store));
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .cookie_provider(jar.clone())
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(60))
            .build()
            .context("building HTTP client")?;
        Ok(Self {
            http,
            jar,
            session_file,
        })
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// Reuses the cached session when ClassDojo still accepts it; otherwise
    /// logs in (which makes ClassDojo send a login email). Returns whether a
    /// fresh login happened.
    pub async fn ensure_session(&self, prompter: &dyn Prompter) -> Result<bool> {
        if self.session_is_valid().await? {
            return Ok(false);
        }
        let creds = prompter.credentials()?;
        self.login(&creds, prompter).await?;
        self.save_session()?;
        // If the session check misreads a good session, every run would log
        // in again and ClassDojo would email each time. Fail loudly instead.
        if !self.session_is_valid().await? {
            bail!(
                "logged in to ClassDojo, but /api/session still doesn't report a parent; \
                 the session check needs fixing (stopping so each run doesn't log in again)"
            );
        }
        Ok(true)
    }

    async fn session_is_valid(&self) -> Result<bool> {
        let url = Url::parse(&format!("{BASE}/api/session"))?;
        let (status, text) = self
            .get_text(&url)
            .await
            .context("checking ClassDojo session")?;
        match status {
            s if s.is_success() => {
                let body: serde_json::Value =
                    serde_json::from_str(&text).context("reading /api/session response")?;
                Ok(body.get("parent").is_some_and(|p| !p.is_null()))
            }
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Ok(false),
            s => bail!("checking ClassDojo session failed: HTTP {s}"),
        }
    }

    async fn login(&self, creds: &Credentials, prompter: &dyn Prompter) -> Result<()> {
        let body = json!({ "login": creds.email, "password": creds.password });
        let err = match self.post_session(&body).await? {
            None => return Ok(()),
            Some(err) => err,
        };
        if !err
            .code
            .as_deref()
            .is_some_and(|c| c.starts_with("ERR_MUST_USE_OTC"))
        {
            bail!("ClassDojo login failed: {}", err.describe());
        }
        let code = prompter
            .one_time_code()
            .context("ClassDojo asked for a one-time login code")?;
        let body = json!({ "login": creds.email, "password": creds.password, "code": code });
        match self.post_session(&body).await? {
            None => Ok(()),
            Some(err) => bail!("ClassDojo login failed: {}", err.describe()),
        }
    }

    /// POSTs a login attempt. `Ok(None)` on success, `Ok(Some(_))` when
    /// ClassDojo rejected it with a structured error.
    async fn post_session(&self, body: &serde_json::Value) -> Result<Option<ApiError>> {
        let resp = self
            .http
            .post(format!("{BASE}/api/session?duration=long"))
            .json(body)
            .send()
            .await
            .context("logging in to ClassDojo")?;
        let status = resp.status();
        if status.is_success() {
            return Ok(None);
        }
        let text = resp.text().await.unwrap_or_default();
        let parsed = serde_json::from_str::<ApiErrorBody>(&text)
            .map(|b| b.error)
            .unwrap_or_default();
        Ok(Some(ApiError { status, ..parsed }))
    }

    /// Writes the cookie jar to the session file (0600).
    pub fn save_session(&self) -> Result<()> {
        let store = self
            .jar
            .lock()
            .map_err(|_| anyhow!("cookie jar lock poisoned"))?;
        let mut buf = Vec::new();
        cookie_store::serde::json::save_incl_expired_and_nonpersistent(&store, &mut buf)
            .map_err(|e| anyhow!("serializing cookies: {e}"))?;
        write_private(&self.session_file, &buf)
            .with_context(|| format!("writing session file {}", self.session_file.display()))
    }

    /// Fetches every post in `range`, newest first, following the feed's
    /// `before=` pagination and stopping once posts are older than the range.
    pub async fn posts_in_range(
        &self,
        range: &DateRange,
        tz: &jiff::tz::TimeZone,
    ) -> Result<Vec<crate::feed::Post>> {
        let mut url = Url::parse(&format!("{BASE}/api/storyFeed?includePrivate=true"))?;
        if let Some(before) = range.first_page_before(tz)? {
            url.query_pairs_mut()
                .append_pair("before", &before.to_string());
        }
        let mut posts = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut visited = HashSet::new();
        loop {
            if !visited.insert(url.to_string()) {
                bail!(
                    "storyFeed returned a next-page link it already returned ({url}); stopping instead of saving a partial archive"
                );
            }
            let page = self.feed_page(&url).await?;
            if page.items.is_empty() {
                break;
            }
            let next = page.links.next.map(|l| l.href);
            let PageSelection {
                posts: selected,
                reached_end,
            } = plan::select_page(page.items, range, tz);
            // Pages can overlap; keep the first copy of each post.
            posts.extend(
                selected
                    .into_iter()
                    .filter(|p| seen_ids.insert(p.id.clone())),
            );
            match next {
                Some(href) if !reached_end => {
                    url = url
                        .join(&href)
                        .context("invalid next-page link in storyFeed")?;
                }
                _ => break,
            }
        }
        Ok(posts)
    }

    async fn feed_page(&self, url: &Url) -> Result<FeedPage> {
        let (status, text) = self.get_text(url).await.context("fetching storyFeed")?;
        if !status.is_success() {
            bail!("fetching storyFeed failed: HTTP {status}");
        }
        serde_json::from_str(&text)
            .context("unexpected storyFeed response shape (did ClassDojo change its API?)")
    }

    /// GETs `url` and returns its status and body, retrying network errors,
    /// 5xx and 429 like media downloads do. The last status is returned
    /// as-is for the caller to judge.
    async fn get_text(&self, url: &Url) -> Result<(StatusCode, String)> {
        let mut attempt = 1;
        loop {
            let result = async {
                let resp = self.http.get(url.clone()).send().await?;
                let status = resp.status();
                Ok::<_, reqwest::Error>((status, resp.text().await?))
            }
            .await;
            let retry = match &result {
                Ok((status, _)) => retryable_status(*status),
                Err(_) => true,
            };
            if !retry || attempt >= ATTEMPTS {
                return Ok(result?);
            }
            tokio::time::sleep(backoff(attempt)).await;
            attempt += 1;
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct ApiErrorBody {
    #[serde(default)]
    error: ApiError,
}

#[derive(Debug, Default, Deserialize)]
struct ApiError {
    #[serde(skip)]
    status: StatusCode,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    detail: Option<String>,
}

impl ApiError {
    fn describe(&self) -> String {
        let mut parts = vec![format!("HTTP {}", self.status)];
        parts.extend(self.message.clone());
        parts.extend(self.detail.clone());
        parts.extend(self.code.clone());
        parts.join(" - ")
    }
}

fn load_cookies(path: &Path) -> Result<CookieStore> {
    match fs::File::open(path) {
        Ok(file) => cookie_store::serde::json::load(BufReader::new(file))
            .map_err(|e| anyhow!("reading session file {}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(CookieStore::default()),
        Err(e) => Err(e).with_context(|| format!("opening session file {}", path.display())),
    }
}

/// Writes `contents` to `path` atomically, readable only by the owner.
fn write_private(path: &Path, contents: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        create_private_dir(dir)?;
    }
    let tmp = temp_path(path)?;
    // Start from a fresh file so the 0600 mode applies; a leftover temp file
    // would keep whatever permissions it already had.
    match fs::remove_file(&tmp) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp)?;
    file.write_all(contents)?;
    file.sync_all()?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// `PATH.tmp`, next to `path`. Appending (rather than replacing the
/// extension) keeps it from clashing with a sibling file or `path` itself.
fn temp_path(path: &Path) -> Result<PathBuf> {
    let mut name = path
        .file_name()
        .with_context(|| format!("{} has no file name", path.display()))?
        .to_os_string();
    name.push(".tmp");
    Ok(path.with_file_name(name))
}

fn create_private_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_private_leaves_sibling_tmp_files_alone() {
        let dir = std::env::temp_dir().join(format!(
            "classdojo-dl-test-{}-write-private",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("cache.tmp"), "unrelated").unwrap();

        write_private(&dir.join("cache.json"), b"one").unwrap();
        assert_eq!(fs::read_to_string(dir.join("cache.tmp")).unwrap(), "unrelated");
        write_private(&dir.join("cache.tmp"), b"two").unwrap();
        assert_eq!(fs::read_to_string(dir.join("cache.json")).unwrap(), "one");
        assert_eq!(fs::read_to_string(dir.join("cache.tmp")).unwrap(), "two");
        assert!(!dir.join("cache.json.tmp").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.join("cache.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        fs::remove_dir_all(dir).unwrap();
    }
}
