//! Pure logic: which posts fall in the requested range, and which files each
//! post turns into. No I/O happens here.

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result};
use jiff::{Span, Timestamp, ZonedDateTime, civil::Date, tz::TimeZone};

use crate::feed::{Attachment, Post};

/// Day folders and file names use this zone, regardless of where the tool runs.
pub const ZONE: &str = "America/Montreal";

pub fn zone() -> TimeZone {
    // The tzdb is bundled into the binary (jiff `tzdb-bundle-always`), so this
    // lookup cannot depend on the host's zoneinfo.
    TimeZone::get(ZONE).expect("bundled tzdb contains America/Montreal")
}

/// Inclusive range of local dates. `None` on either side means unbounded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DateRange {
    pub since: Option<Date>,
    pub until: Option<Date>,
}

impl DateRange {
    /// Range covering `today` and the `days - 1` days before it.
    pub fn last_days(today: Date, days: u32) -> Result<Self> {
        anyhow::ensure!(days >= 1, "--days must be at least 1");
        let back = Span::new()
            .try_days(i64::from(days) - 1)
            .ok()
            .context("--days goes too far back")?;
        let since = today
            .checked_sub(back)
            .context("--days goes too far back")?;
        Ok(Self {
            since: Some(since),
            until: None,
        })
    }

    pub fn contains(&self, day: Date) -> bool {
        self.since.is_none_or(|s| day >= s) && self.until.is_none_or(|u| day <= u)
    }

    /// The `before=` cursor for the first feed page: the start of the day
    /// after `until`, so the newest post returned is on or before `until`.
    pub fn first_page_before(&self, tz: &TimeZone) -> Result<Option<Timestamp>> {
        let Some(until) = self.until else {
            return Ok(None);
        };
        let next_day = until.tomorrow().context("--until is out of range")?;
        let start = next_day
            .to_zoned_datetime(tz.clone())
            .context("cannot resolve start of day")?;
        Ok(Some(start.timestamp()))
    }
}

/// Result of looking at one feed page.
#[derive(Debug)]
pub struct PageSelection {
    /// Posts on this page that fall in the range.
    pub posts: Vec<Post>,
    /// True once the page reached posts older than `since`; no need to fetch
    /// further pages because the feed is newest-first.
    pub reached_end: bool,
}

pub fn select_page(items: Vec<Post>, range: &DateRange, tz: &TimeZone) -> PageSelection {
    let mut reached_end = false;
    let mut posts = Vec::new();
    for post in items {
        let day = local(post.time, tz).date();
        if range.since.is_some_and(|s| day < s) {
            reached_end = true;
            continue;
        }
        if range.contains(day) {
            posts.push(post);
        }
    }
    PageSelection { posts, reached_end }
}

/// Everything needed to write one post to disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostPlan {
    pub id: String,
    pub time: Timestamp,
    /// Local date, used as the `YYYY-MM-DD` folder name.
    pub day: Date,
    /// `HHMMSS` in local time; prefix of every file belonging to the post.
    pub stem: String,
    pub markdown: String,
    pub media: Vec<MediaPlan>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaPlan {
    pub file_name: String,
    pub url: String,
}

impl PostPlan {
    pub fn day_dir(&self) -> String {
        self.day.to_string()
    }

    pub fn markdown_file_name(&self) -> String {
        format!("{}.md", self.stem)
    }
}

/// The post `.md` files already on disk in the day folders a run touches:
/// (day, stem) → the post ID recorded in the file, or `None` for a file
/// without one.
#[derive(Debug, Default)]
pub struct Archive(HashMap<(Date, String), Option<String>>);

impl Archive {
    /// Records an existing `DAY/STEM.md` with its contents.
    pub fn record(&mut self, day: Date, stem: String, markdown: &str) {
        let owner = post_id_of(markdown).map(str::to_string);
        self.0.insert((day, stem), owner);
    }

    /// The recorded owner of `DAY/STEM.md`: `None` when there is no such
    /// file, `Some(None)` when it records no post ID.
    #[cfg(test)]
    pub fn owner(&self, day: Date, stem: &str) -> Option<Option<&str>> {
        self.0.get(&(day, stem.to_string())).map(Option::as_deref)
    }

    /// The stem on `day` with base `base` whose `.md` records `id`, if any.
    fn stem_owned_by(&self, day: Date, base: &str, id: &str) -> Option<&str> {
        self.0
            .iter()
            .filter(|((d, stem), owner)| {
                *d == day && owner.as_deref() == Some(id) && has_base(stem, base)
            })
            .map(|((_, stem), _)| stem.as_str())
            .min()
    }

    /// Whether `stem` on `day` may be claimed by a new post: there is no
    /// `.md` for it, or that `.md` records no post ID.
    fn is_unowned(&self, day: Date, stem: &str) -> bool {
        self.0
            .get(&(day, stem.to_string()))
            .is_none_or(Option::is_none)
    }
}

/// Plans every post, naming each by its local `HHMMSS`.
///
/// A stem is claimed once and recorded in the post's `.md` (front matter
/// `id:`), so a post keeps its stem on every later run and no other post
/// ever takes it. Posts that share a day and second (the same story posted
/// to two classes, or the repeated hour when daylight saving time ends) get
/// `HHMMSS`, `HHMMSS-2`, `HHMMSS-3`, ... New posts claim in ID order, which
/// for ClassDojo's ObjectId-style IDs is creation order.
pub fn plan_posts(posts: &[Post], tz: &TimeZone, archive: &Archive) -> Vec<PostPlan> {
    let mut order: Vec<usize> = (0..posts.len()).collect();
    order.sort_by(|&a, &b| posts[a].id.cmp(&posts[b].id));

    let mut claimed: HashSet<(Date, String)> = HashSet::new();
    let mut stems: Vec<Option<String>> = vec![None; posts.len()];
    for i in order {
        let post = &posts[i];
        let zoned = local(post.time, tz);
        let (day, base) = (zoned.date(), base_stem(&zoned));
        let stem = match archive.stem_owned_by(day, &base, &post.id) {
            Some(stem) => stem.to_string(),
            None => (1..)
                .map(|n| stem_candidate(&base, n))
                .find(|stem| {
                    !claimed.contains(&(day, stem.clone())) && archive.is_unowned(day, stem)
                })
                .expect("an unbounded candidate list always has a free stem"),
        };
        claimed.insert((day, stem.clone()));
        stems[i] = Some(stem);
    }

    posts
        .iter()
        .zip(stems)
        .map(|(post, stem)| {
            let stem = stem.expect("every post was assigned a stem");
            plan_post(post, &local(post.time, tz), stem)
        })
        .collect()
}

fn base_stem(zoned: &ZonedDateTime) -> String {
    zoned.strftime("%H%M%S").to_string()
}

/// The `n`th stem for a base: `HHMMSS`, then `HHMMSS-2`, `HHMMSS-3`, ...
fn stem_candidate(base: &str, n: u32) -> String {
    if n == 1 {
        base.to_string()
    } else {
        format!("{base}-{n}")
    }
}

/// Whether `stem` is `base` or `base-N` for some N ≥ 2.
fn has_base(stem: &str, base: &str) -> bool {
    match stem.strip_prefix(base) {
        Some("") => true,
        Some(rest) => rest
            .strip_prefix('-')
            .and_then(|n| n.parse::<u32>().ok())
            .is_some_and(|n| n >= 2),
        None => false,
    }
}

/// The post ID recorded in a post `.md`'s front matter.
fn post_id_of(markdown: &str) -> Option<&str> {
    let front = markdown.strip_prefix("---\n")?;
    front
        .lines()
        .take_while(|line| *line != "---")
        .find_map(|line| line.strip_prefix("id:"))
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

fn plan_post(post: &Post, zoned: &ZonedDateTime, stem: String) -> PostPlan {
    let media: Vec<(MediaPlan, &Attachment)> = post
        .contents
        .attachments
        .iter()
        .enumerate()
        .map(|(i, att)| {
            let plan = MediaPlan {
                file_name: format!("{stem}_{:02}.{}", i + 1, extension(att)),
                url: att.path.clone(),
            };
            (plan, att)
        })
        .collect();
    let markdown = render_markdown(post, zoned, &media);
    PostPlan {
        id: post.id.clone(),
        time: post.time,
        day: zoned.date(),
        stem,
        markdown,
        media: media.into_iter().map(|(plan, _)| plan).collect(),
    }
}

fn local(time: Timestamp, tz: &TimeZone) -> ZonedDateTime {
    time.to_zoned_datetime(tz.clone())
}

/// File extension, from the content type, then the URL, then the attachment type.
fn extension(att: &Attachment) -> String {
    let from_content_type = att.content_type.as_deref().and_then(|ct| {
        Some(match ct.to_ascii_lowercase().as_str() {
            "image/jpeg" | "image/jpg" => "jpg",
            "image/png" => "png",
            "image/gif" => "gif",
            "image/webp" => "webp",
            "image/heic" => "heic",
            "video/mp4" => "mp4",
            "video/quicktime" => "mov",
            "application/pdf" => "pdf",
            _ => return None,
        })
    });
    if let Some(ext) = from_content_type {
        return ext.to_string();
    }
    if let Some(ext) = url_extension(&att.path) {
        return ext;
    }
    match att.kind.as_str() {
        "photo" => "jpg",
        "video" => "mp4",
        _ => "bin",
    }
    .to_string()
}

fn url_extension(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next()?;
    let last = path.rsplit('/').next()?;
    let (_, ext) = last.rsplit_once('.')?;
    let valid = !ext.is_empty() && ext.len() <= 5 && ext.chars().all(|c| c.is_ascii_alphanumeric());
    valid.then(|| ext.to_ascii_lowercase())
}

fn render_markdown(
    post: &Post,
    zoned: &ZonedDateTime,
    media: &[(MediaPlan, &Attachment)],
) -> String {
    let mut heading = vec![zoned.strftime("%Y-%m-%d %H:%M").to_string()];
    let sender = post.sender_name.as_deref().or(post.header_text.as_deref());
    heading.extend(nonempty(sender).map(str::to_string));
    heading.extend(nonempty(post.header_subtext.as_deref()).map(str::to_string));

    let mut out = format!("---\nid: {}\n---\n\n", post.id.trim());
    out.push_str(&format!("# {}\n\n", heading.join(" · ")));
    if post.private {
        out.push_str("_Private post_\n\n");
    }
    if let Some(body) = nonempty(post.contents.body.as_deref()) {
        out.push_str(body.trim_end());
        out.push_str("\n\n");
    }
    for (plan, att) in media {
        let line = match att.kind.as_str() {
            "photo" => format!("![]({})", plan.file_name),
            kind => format!("[{kind}]({})", plan.file_name),
        };
        out.push_str(&line);
        out.push_str("\n\n");
    }
    let trimmed = out.trim_end().len();
    out.truncate(trimmed);
    out.push('\n');
    out
}

fn nonempty(s: Option<&str>) -> Option<&str> {
    s.filter(|s| !s.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::FeedPage;
    use jiff::civil::date;

    const FIXTURE: &str = include_str!("../tests/fixtures/feed_page.json");

    fn fixture() -> FeedPage {
        serde_json::from_str(FIXTURE).expect("fixture parses")
    }

    fn plan_one(post: &Post) -> PostPlan {
        plan_posts(std::slice::from_ref(post), &zone(), &Archive::default()).remove(0)
    }

    fn post(id: &str) -> Post {
        fixture()
            .items
            .into_iter()
            .find(|p| p.id == id)
            .expect("post in fixture")
    }

    #[test]
    fn fixture_parses_and_ignores_unknown_fields() {
        let page = fixture();
        assert_eq!(page.items.len(), 4);
        assert!(page.links.next.is_some());
    }

    #[test]
    fn missing_required_field_fails_loudly() {
        let json = r#"{"_items":[{"_id":"x","contents":{}}],"_links":{}}"#;
        let err = serde_json::from_str::<FeedPage>(json).unwrap_err();
        assert!(err.to_string().contains("time"), "{err}");
    }

    #[test]
    fn day_and_stem_use_montreal_time() {
        // 2026-12-04T03:30:15Z is 22:30:15 on Dec 3 in Montreal (UTC-5).
        let plan = plan_one(&post("evening"));
        assert_eq!(plan.day_dir(), "2026-12-03");
        assert_eq!(plan.stem, "223015");
        assert_eq!(plan.markdown_file_name(), "223015.md");
    }

    #[test]
    fn media_are_named_by_position_with_extension_fallbacks() {
        let plan = plan_one(&post("photos"));
        let names: Vec<_> = plan.media.iter().map(|m| m.file_name.as_str()).collect();
        // jpeg content type, missing content type (URL .jpg), video/mp4,
        // missing content type and no URL extension (falls back to type).
        assert_eq!(
            names,
            [
                "143559_01.jpg",
                "143559_02.jpg",
                "143559_03.mp4",
                "143559_04.mp4"
            ]
        );
        assert!(plan.media[0].url.contains("Signature="));
    }

    #[test]
    fn markdown_for_post_with_media() {
        let plan = plan_one(&post("photos"));
        assert_eq!(
            plan.markdown,
            "---\nid: photos\n---\n\n# 2026-12-03 14:35 · Ms. Teacher · Robins\n\
             \n\
             What a day!\n\
             Have a good afternoon!\n\
             \n\
             ![](143559_01.jpg)\n\
             \n\
             ![](143559_02.jpg)\n\
             \n\
             [video](143559_03.mp4)\n\
             \n\
             [video](143559_04.mp4)\n"
        );
    }

    #[test]
    fn markdown_for_private_text_only_post() {
        let plan = plan_one(&post("private"));
        assert!(plan.media.is_empty());
        assert_eq!(
            plan.markdown,
            "---\nid: private\n---\n\n# 2026-08-27 14:09 · Ms. Teacher · Ducklings\n\
             \n\
             _Private post_\n\
             \n\
             A note about your child.\n"
        );
    }

    #[test]
    fn markdown_for_media_only_post_falls_back_to_header_text() {
        let plan = plan_one(&post("evening"));
        assert_eq!(
            plan.markdown,
            "---\nid: evening\n---\n\n# 2026-12-03 22:30 · School Event · Daycare\n\n![](223015_01.png)\n"
        );
    }

    #[test]
    fn last_days_includes_today() {
        let range = DateRange::last_days(date(2026, 12, 3), 7).unwrap();
        assert_eq!(range.since, Some(date(2026, 11, 27)));
        assert_eq!(range.until, None);
        assert!(DateRange::last_days(date(2026, 12, 3), 0).is_err());
        assert!(DateRange::last_days(date(2026, 12, 3), u32::MAX).is_err());
    }

    #[test]
    fn first_page_before_is_start_of_next_local_day() {
        let range = DateRange {
            since: None,
            until: Some(date(2026, 12, 3)),
        };
        let before = range.first_page_before(&zone()).unwrap().unwrap();
        assert_eq!(before.to_string(), "2026-12-04T05:00:00Z");
        assert_eq!(
            DateRange::default().first_page_before(&zone()).unwrap(),
            None
        );
    }

    #[test]
    fn select_page_filters_and_detects_end() {
        let tz = zone();
        let range = DateRange {
            since: Some(date(2026, 12, 3)),
            until: Some(date(2026, 12, 3)),
        };
        let sel = select_page(fixture().items, &range, &tz);
        let ids: Vec<_> = sel.posts.iter().map(|p| p.id.as_str()).collect();
        // "late" is on Dec 4 local; "private" is older than since.
        assert_eq!(ids, ["evening", "photos"]);
        assert!(sel.reached_end);

        let sel = select_page(fixture().items, &DateRange::default(), &tz);
        assert_eq!(sel.posts.len(), 4);
        assert!(!sel.reached_end);
    }

    const A: &str = "65718f2b0000000000a1b2c3";
    const B: &str = "65718f2b0000000000d4e5f6";
    const DAY: Date = date(2026, 12, 3);

    fn photos_post(id: &str) -> Post {
        let mut p = post("photos");
        p.id = id.into();
        p
    }

    fn stems(plans: &[PostPlan]) -> Vec<&str> {
        plans.iter().map(|p| p.stem.as_str()).collect()
    }

    fn archive_with(entries: &[(&str, Option<&str>)]) -> Archive {
        let mut archive = Archive::default();
        for (stem, owner) in entries {
            let markdown = match owner {
                Some(id) => format!("---\nid: {id}\n---\n\n# heading\n"),
                None => "# heading\n".to_string(),
            };
            archive.record(DAY, stem.to_string(), &markdown);
        }
        archive
    }

    #[test]
    fn markdown_records_post_id_in_front_matter() {
        let plan = plan_one(&photos_post(A));
        assert!(
            plan.markdown
                .starts_with(&format!("---\nid: {A}\n---\n\n# "))
        );
        assert_eq!(post_id_of(&plan.markdown), Some(A));
    }

    #[test]
    fn front_matter_without_id_is_unowned() {
        assert_eq!(post_id_of("# heading\n"), None);
        assert_eq!(post_id_of("---\ntitle: x\n---\n\n# heading\n"), None);
        assert_eq!(post_id_of("---\n---\nid: late\n"), None);
    }

    #[test]
    fn same_second_posts_get_counter_stems_in_id_order() {
        for posts in [
            [photos_post(A), photos_post(B), post("evening")],
            [photos_post(B), photos_post(A), post("evening")],
        ] {
            let plans = plan_posts(&posts, &zone(), &Archive::default());
            let by_id = |id: &str| plans.iter().find(|p| p.id == id).unwrap();
            assert_eq!(by_id(A).stem, "143559");
            assert_eq!(by_id(B).stem, "143559-2");
            assert_eq!(by_id("evening").stem, "223015");
            assert_eq!(by_id(B).media[0].file_name, "143559-2_01.jpg");
            assert!(by_id(B).markdown.contains("![](143559-2_01.jpg)"));
        }
    }

    #[test]
    fn ids_sharing_a_tail_get_distinct_stems() {
        let posts = [
            photos_post("65718f2b11111111a1b2c3d4"),
            photos_post("65718f2b22222222a1b2c3d4"),
        ];
        let plans = plan_posts(&posts, &zone(), &Archive::default());
        assert_eq!(stems(&plans), ["143559", "143559-2"]);
    }

    #[test]
    fn stem_owned_by_another_post_is_not_reused() {
        let archive = archive_with(&[("143559", Some(A))]);
        let plans = plan_posts(&[photos_post(B)], &zone(), &archive);
        assert_eq!(stems(&plans), ["143559-2"]);
    }

    #[test]
    fn existing_owner_keeps_its_stem_when_a_peer_appears() {
        // B sorts after A, but A already owns the plain stem on disk.
        let archive = archive_with(&[("143559", Some(B))]);
        let plans = plan_posts(&[photos_post(B), photos_post(A)], &zone(), &archive);
        assert_eq!(stems(&plans), ["143559", "143559-2"]);

        // Later, only A is visible: it keeps its own stem.
        let archive = archive_with(&[("143559", Some(B)), ("143559-2", Some(A))]);
        let plans = plan_posts(&[photos_post(A)], &zone(), &archive);
        assert_eq!(stems(&plans), ["143559-2"]);
    }

    #[test]
    fn unmarked_markdown_is_adopted() {
        let archive = archive_with(&[("143559", None)]);
        let plans = plan_posts(&[photos_post(A)], &zone(), &archive);
        assert_eq!(stems(&plans), ["143559"]);
    }

    #[test]
    fn owned_stem_with_other_base_is_not_reused() {
        // A once lived at 12:00:00 (its time was edited); it now gets 143559.
        let archive = archive_with(&[("120000", Some(A))]);
        let plans = plan_posts(&[photos_post(A)], &zone(), &archive);
        assert_eq!(stems(&plans), ["143559"]);
        assert!(!has_base("143559-x", "143559"));
        assert!(!has_base("143559-1", "143559"));
        assert!(has_base("143559-12", "143559"));
    }
}
