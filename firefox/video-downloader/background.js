const extensionApi = globalThis.browser ?? globalThis.chrome;

const VALID_VIDEO_EXTENSIONS = [
  "mp4",
  "webm",
  "mov",
  "avi",
  "mkv",
  "flv",
  "wmv",
  "m4v",
  "mpeg",
  "mpg",
  "ogv",
  "3gp",
  "ts",
  "m3u8",
];

const VIDEO_MIME_EXTENSIONS = new Map([
  ["video/mp4", "mp4"],
  ["video/webm", "webm"],
  ["video/quicktime", "mov"],
  ["video/x-msvideo", "avi"],
  ["video/x-matroska", "mkv"],
  ["video/x-flv", "flv"],
  ["video/x-ms-wmv", "wmv"],
  ["video/x-m4v", "m4v"],
  ["video/mpeg", "mpeg"],
  ["video/ogg", "ogv"],
  ["video/3gpp", "3gp"],
  ["video/mp2t", "ts"],
  ["application/vnd.apple.mpegurl", "m3u8"],
  ["application/x-mpegurl", "m3u8"],
]);

function sanitizeFilenamePart(s) {
  return (
    (s || "video")
      .replace(/^new\b[\s\-_:,.]*/i, "")
      .replace(/^latest\b[\s\-_:,.]*/i, "")
      .replace(/^watch[\W_]download\b[\s\-_:,.]*/i, "")
      .replace(/^watch\b[\s\-_:,.]*/i, "")
      .replace(/^download\b[\s\-_:,.]*/i, "")
      .replace(/on the sexyporn/gi, " ")
      .replace(/https?:\/\/\S+|www\.\S+/gi, " ")
      .replace(/[\\\/:*?"<>|]+/g, " ")
      .replace(/\s+/g, " ")
      .trim()
      .slice(0, 180) || "video"
  );
}

function extensionFromUrl(url) {
  try {
    const match = new URL(url).pathname.match(/\.([a-z0-9]+)\/*$/i);
    const ext = match?.[1].toLowerCase();
    return VALID_VIDEO_EXTENSIONS.includes(ext) ? ext : null;
  } catch {
    return null;
  }
}

function extensionFromContentType(contentType) {
  const mime = contentType?.split(";", 1)[0].trim().toLowerCase();
  return VIDEO_MIME_EXTENSIONS.get(mime) ?? "mp4";
}

function buildFilename(title, ext, suffix = "") {
  const base = sanitizeFilenamePart(title);
  const cleanSuffix = suffix ? sanitizeFilenamePart(suffix).slice(0, 40) : "";
  return `${cleanSuffix ? `${base} - ${cleanSuffix}` : base}.${ext}`;
}

function qualityFromUrl(url) {
  const match = url.match(
    /(?:^|[^a-z0-9])(2160|1440|1080|720|480|360)p(?:[^a-z0-9]|$)/i,
  );
  if (match) return `${match[1]}p`;
  const k = url.match(/(?:^|[^a-z0-9])(4k|8k)(?:[^a-z0-9]|$)/i);
  return k ? k[1].toUpperCase() : "";
}

function filenameQuality(candidate) {
  if (candidate.label && /^[\w .+-]{1,30}$/.test(candidate.label.trim())) {
    return candidate.label.trim();
  }
  if (candidate.height) return `${candidate.height}p`;
  return qualityFromUrl(candidate.url);
}

function displayQuality(candidate) {
  const parts = [];
  if (candidate.width && candidate.height) {
    parts.push(`${candidate.width}×${candidate.height}`);
  }
  if (candidate.label && !parts.some((p) => p.includes(candidate.label))) {
    parts.push(candidate.label.trim());
  }
  if (parts.length === 0) {
    const fromUrl = qualityFromUrl(candidate.url);
    if (fromUrl) parts.push(fromUrl);
  }
  return parts.join(" · ") || "Quality unknown";
}

// Runs inside each frame of the page. It must be self-contained because the
// function is serialized and injected into the page.
async function extractVideosFromFrame() {
  const collectVideos = () => {
    const videos = [];
    const seen = new Set();
    const walk = (root) => {
      if (!root || !root.querySelectorAll) return;
      for (const video of root.querySelectorAll("video")) {
        if (!seen.has(video)) {
          seen.add(video);
          videos.push(video);
        }
      }
      for (const el of root.querySelectorAll("*")) {
        if (el.shadowRoot) walk(el.shadowRoot);
      }
    };
    walk(document);
    return videos;
  };

  const isVisible = (el) => {
    const style = getComputedStyle(el);
    if (
      style.display === "none" ||
      style.visibility === "hidden" ||
      Number(style.opacity) === 0
    ) {
      return false;
    }
    const rect = el.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0;
  };

  const collectCandidates = () => {
    const byUrl = new Map();
    let sawBlob = false;

    for (const video of collectVideos()) {
      const rect = video.getBoundingClientRect();
      const visible = isVisible(video);
      const currentSrc = video.currentSrc;

      const rawSources = [];
      if (currentSrc) rawSources.push({ raw: currentSrc, label: "" });
      const attr = video.getAttribute("src");
      if (attr) rawSources.push({ raw: attr, label: "" });
      for (const source of video.querySelectorAll("source[src]")) {
        const src = source.getAttribute("src");
        if (!src) continue;
        const label =
          source.getAttribute("label") ||
          source.getAttribute("res") ||
          source.getAttribute("data-quality") ||
          source.getAttribute("title") ||
          "";
        rawSources.push({ raw: src, label });
      }

      for (const { raw, label } of rawSources) {
        let abs;
        try {
          abs = new URL(raw, document.baseURI).href;
        } catch {
          continue;
        }
        if (/^(?:blob|data):/i.test(abs)) {
          sawBlob = true;
          continue;
        }
        if (!/^https?:/i.test(abs)) continue;

        // The player only reports media properties for its selected resource.
        const current = abs === currentSrc;
        const candidate = {
          url: abs,
          label,
          visible,
          area: Math.max(0, rect.width * rect.height),
          playing: current && !video.paused && !video.ended && video.readyState > 0,
          width: current && video.videoWidth > 0 ? video.videoWidth : null,
          height: current && video.videoHeight > 0 ? video.videoHeight : null,
          duration:
            current && Number.isFinite(video.duration) && video.duration > 0
              ? Math.round(video.duration)
              : null,
        };
        const existing = byUrl.get(abs);
        if (!existing) {
          byUrl.set(abs, candidate);
          continue;
        }
        if (!existing.label && candidate.label) existing.label = candidate.label;
        existing.playing = existing.playing || candidate.playing;
        existing.visible = existing.visible || candidate.visible;
        existing.area = Math.max(existing.area, candidate.area);
        existing.width = existing.width || candidate.width;
        existing.height = existing.height || candidate.height;
        existing.duration = existing.duration || candidate.duration;
      }
    }

    return { candidates: [...byUrl.values()], sawBlob };
  };

  // Some players attach the real URL shortly after the play click. Give them a
  // short moment instead of failing immediately.
  const deadline = Date.now() + 1500;
  let found = collectCandidates();
  while (found.candidates.length === 0 && Date.now() < deadline) {
    await new Promise((resolve) => setTimeout(resolve, 150));
    const next = collectCandidates();
    if (next.candidates.length > 0 || next.sawBlob) {
      found = next;
      if (next.candidates.length > 0) break;
    }
  }

  const pageTitle = document.title || "";
  if (found.candidates.length === 0) {
    if (found.sawBlob) return { pageTitle, error: "blob-url" };
    return { pageTitle, error: "no-video" };
  }
  return { pageTitle, candidates: found.candidates };
}

async function getRemoteInfo(url) {
  if (typeof fetch !== "function") return { size: null, contentType: null };
  const controller =
    typeof AbortController === "function" ? new AbortController() : null;
  const timer = controller
    ? setTimeout(() => controller.abort(), 1800)
    : null;
  try {
    const response = await fetch(url, {
      method: "HEAD",
      credentials: "omit",
      signal: controller?.signal,
    });
    if (!response.ok) return { size: null, contentType: null };
    const length = Number(response.headers.get("content-length"));
    return {
      size: Number.isFinite(length) && length > 0 ? length : null,
      contentType: response.headers.get("content-type") || null,
    };
  } catch {
    return { size: null, contentType: null };
  } finally {
    if (timer) clearTimeout(timer);
  }
}

function compareCandidates(clickedFrameId) {
  return (a, b) => {
    if (a.playing !== b.playing) return a.playing ? -1 : 1;
    if (a.visible !== b.visible) return a.visible ? -1 : 1;
    const aPixels = (a.width || 0) * (a.height || 0);
    const bPixels = (b.width || 0) * (b.height || 0);
    if (aPixels !== bPixels) return bPixels - aPixels;
    if (a.area !== b.area) return b.area - a.area;
    const aClicked = a.frameId === clickedFrameId;
    const bClicked = b.frameId === clickedFrameId;
    return Number(bClicked) - Number(aClicked);
  };
}

// Injected into the top frame to render a shadow-DOM chooser for multiple videos.
function showVideoChooser(candidates) {
  const previous = document.getElementById("trigger-vid-dl-chooser");
  if (previous) previous.remove();

  const host = document.createElement("div");
  host.id = "trigger-vid-dl-chooser";
  host.style.cssText =
    "all:initial;position:fixed;inset:0;z-index:2147483647;display:flex;align-items:center;justify-content:center;background:rgba(0,0,0,.55);font-family:system-ui,-apple-system,sans-serif;";

  const shadow = host.attachShadow({ mode: "open" });
  const style = document.createElement("style");
  style.textContent = `
    * { box-sizing: border-box; }
    .panel { width: min(680px, calc(100vw - 32px)); max-height: calc(100vh - 32px); overflow: auto; background: #15171c; color: #f2f4f8; border: 1px solid #343946; border-radius: 12px; padding: 18px; box-shadow: 0 18px 60px rgba(0,0,0,.5); }
    .header { display: flex; align-items: center; justify-content: space-between; gap: 12px; margin-bottom: 12px; }
    h2 { margin: 0; font-size: 18px; font-weight: 650; }
    .close { border: 0; border-radius: 8px; background: #2a2f3a; color: #f2f4f8; font-size: 18px; width: 32px; height: 32px; cursor: pointer; }
    .close:hover { background: #3a4150; }
    .hint { margin: 0 0 12px; color: #a9b0bf; font-size: 13px; }
    .list { display: flex; flex-direction: column; gap: 8px; }
    .item { display: block; width: 100%; text-align: left; border: 1px solid #343946; border-radius: 10px; background: #1e222b; color: inherit; padding: 12px; cursor: pointer; }
    .item:hover { border-color: #6ea8fe; background: #242a35; }
    .item:disabled { opacity: .6; cursor: wait; }
    .name { font-size: 14px; font-weight: 600; word-break: break-word; }
    .meta { margin-top: 5px; color: #c7cedb; font-size: 12px; line-height: 1.5; }
    .url { margin-top: 5px; color: #8993a6; font-size: 11px; word-break: break-all; }
    .badge { display: inline-block; margin-left: 6px; padding: 1px 6px; border-radius: 999px; background: #254a2d; color: #9ae6aa; font-size: 11px; font-weight: 600; vertical-align: 1px; }
    .status { margin-top: 10px; color: #ff9f9f; font-size: 12px; min-height: 1em; }
  `;
  shadow.appendChild(style);

  const panel = document.createElement("div");
  panel.className = "panel";
  const header = document.createElement("div");
  header.className = "header";
  const title = document.createElement("h2");
  title.textContent = "Choose a video to download";
  const close = document.createElement("button");
  close.className = "close";
  close.type = "button";
  close.setAttribute("aria-label", "Close");
  close.textContent = "×";
  header.append(title, close);

  const hint = document.createElement("p");
  hint.className = "hint";
  hint.textContent = `${candidates.length} downloadable videos found. Pick one:`;

  const list = document.createElement("div");
  list.className = "list";
  const status = document.createElement("div");
  status.className = "status";

  const removeChooser = () => {
    host.remove();
    document.removeEventListener("keydown", onKeyDown, true);
  };
  const onKeyDown = (event) => {
    if (event.key === "Escape") {
      event.preventDefault();
      removeChooser();
    }
  };
  close.addEventListener("click", removeChooser);
  host.addEventListener("click", (event) => {
    if (event.composedPath()[0] === host) removeChooser();
  });
  document.addEventListener("keydown", onKeyDown, true);

  const formatBytes = (bytes) => {
    if (!Number.isFinite(bytes) || bytes <= 0) return null;
    if (bytes >= 1024 ** 3) return `${(bytes / 1024 ** 3).toFixed(2)} GB`;
    if (bytes >= 1024 ** 2) return `${(bytes / 1024 ** 2).toFixed(1)} MB`;
    if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`;
    return `${bytes} B`;
  };
  const formatDuration = (seconds) => {
    if (!Number.isFinite(seconds) || seconds <= 0) return null;
    const h = Math.floor(seconds / 3600);
    const m = Math.floor((seconds % 3600) / 60);
    const s = Math.floor(seconds % 60);
    return h > 0
      ? `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`
      : `${m}:${String(s).padStart(2, "0")}`;
  };

  for (const candidate of candidates) {
    const button = document.createElement("button");
    button.className = "item";
    button.type = "button";

    const name = document.createElement("div");
    name.className = "name";
    name.textContent = candidate.filename;
    if (candidate.playing) {
      const badge = document.createElement("span");
      badge.className = "badge";
      badge.textContent = "Playing";
      name.appendChild(badge);
    }

    const meta = document.createElement("div");
    meta.className = "meta";
    const metaParts = [
      candidate.quality,
      candidate.format,
      formatDuration(candidate.duration),
      formatBytes(candidate.size),
    ].filter(Boolean);
    meta.textContent = metaParts.join(" · ");

    const url = document.createElement("div");
    url.className = "url";
    url.textContent = candidate.url;

    button.append(name, meta, url);
    button.addEventListener("click", async () => {
      button.disabled = true;
      status.textContent = "";
      try {
        const api = globalThis.browser ?? globalThis.chrome;
        const response = await api.runtime.sendMessage({
          type: "trigger-vid-dl:download",
          url: candidate.url,
          filename: candidate.filename,
        });
        if (response && response.ok === false) {
          throw new Error(response.error || "Download failed");
        }
        removeChooser();
      } catch (err) {
        button.disabled = false;
        status.textContent = `Could not start download: ${err?.message || err}`;
      }
    });
    list.appendChild(button);
  }

  panel.append(header, hint, list, status);
  shadow.appendChild(panel);
  document.documentElement.appendChild(host);
}

async function startDownload(url, filename, tab) {
  if (!/^https?:\/\//i.test(url)) {
    throw new Error("Refusing to download a non-http(s) URL");
  }
  const downloadOptions = {
    url,
    filename,
    saveAs: true,
  };
  if (tab?.cookieStoreId) {
    downloadOptions.cookieStoreId = tab.cookieStoreId;
  }
  await extensionApi.downloads.download(downloadOptions);
}

// Listener for selections made in the injected chooser.
extensionApi.runtime.onMessage.addListener((message, sender, sendResponse) => {
  if (message?.type !== "trigger-vid-dl:download") return false;
  const url = typeof message.url === "string" ? message.url : "";
  const filename = typeof message.filename === "string" ? message.filename : "";
  if (!url || !filename) {
    sendResponse?.({ ok: false, error: "Missing URL or filename" });
    return false;
  }
  startDownload(url, filename, sender?.tab).then(
    () => sendResponse?.({ ok: true }),
    (err) => {
      console.error("[Trigger Vid DL] failed:", err);
      sendResponse?.({ ok: false, error: err?.message || String(err) });
    },
  );
  return true;
});

// Create the right-click menu on install
extensionApi.runtime.onInstalled.addListener(() => {
  extensionApi.contextMenus.create({
    id: "trigger-vid-dl",
    title: "Trigger Vid DL",
    contexts: ["page", "video"], // show on page or when right-clicking a <video>
  });
});

// When clicked, inject a tiny extractor in every frame of the page
extensionApi.contextMenus.onClicked.addListener(async (info, tab) => {
  if (info.menuItemId !== "trigger-vid-dl" || !tab?.id) return;

  try {
    let results;
    try {
      results = await extensionApi.scripting.executeScript({
        target: { tabId: tab.id, allFrames: true },
        func: extractVideosFromFrame,
      });
    } catch (err) {
      // Some pages have frames the extension cannot inject into. Still try the
      // top frame so same-page players keep working.
      console.warn("[Trigger Vid DL] all-frame injection failed, trying top frame:", err);
      results = await extensionApi.scripting.executeScript({
        target: { tabId: tab.id },
        func: extractVideosFromFrame,
      });
    }

    const byUrl = new Map();
    let topFrameTitle = "";
    for (const { frameId, result } of results || []) {
      if (frameId === 0 && result?.pageTitle) topFrameTitle = result.pageTitle;
      if (!result || result.error || !Array.isArray(result.candidates)) continue;
      for (const candidate of result.candidates) {
        if (!candidate?.url) continue;
        const item = {
          ...candidate,
          frameId,
        };
        const existing = byUrl.get(item.url);
        if (!existing) {
          byUrl.set(item.url, item);
          continue;
        }
        if (!existing.label && item.label) existing.label = item.label;
        existing.playing = existing.playing || item.playing;
        existing.visible = existing.visible || item.visible;
        existing.area = Math.max(existing.area, item.area);
        existing.width = existing.width || item.width;
        existing.height = existing.height || item.height;
        existing.duration = existing.duration || item.duration;
      }
    }

    const candidates = [...byUrl.values()].sort(compareCandidates(info.frameId));

    if (candidates.length === 0) {
      const hadBlob = (results || []).some(({ result }) => result?.error === "blob-url");
      console.warn(
        "[Trigger Vid DL]",
        hadBlob
          ? "Video is using a blob: URL, which cannot be downloaded directly. Press play first; if it still uses blob:, this player is unsupported."
          : "No playable <video> with a downloadable URL found. Press play on the video, then try again.",
      );
      return;
    }

    const pageTitle = tab.title || topFrameTitle || "video";
    const enriched = await Promise.all(
      candidates.map(async (candidate) => {
        const ext = extensionFromUrl(candidate.url);
        // Only the chooser needs sizes. Skip HEAD for a known single format.
        const remote = candidates.length > 1 || !ext
          ? await getRemoteInfo(candidate.url)
          : null;
        return {
          ...candidate,
          ext: ext ?? extensionFromContentType(remote?.contentType),
          size: remote?.size,
        };
      }),
    );

    if (enriched.length === 1) {
      const { url, ext } = enriched[0];
      await startDownload(url, buildFilename(pageTitle, ext), tab);
      return;
    }

    const usedNames = new Map();
    const chooserCandidates = enriched.map((candidate) => {
      const quality = filenameQuality(candidate);
      const { ext } = candidate;
      let filename = buildFilename(pageTitle, ext, quality);
      const count = usedNames.get(filename) || 0;
      usedNames.set(filename, count + 1);
      if (count > 0) {
        filename = `${filename.slice(0, -(ext.length + 1))} (${count + 1}).${ext}`;
      }
      return {
        url: candidate.url,
        filename,
        quality: displayQuality(candidate),
        format: ext.toUpperCase(),
        duration: candidate.duration,
        size: candidate.size,
        playing: Boolean(candidate.playing),
      };
    });

    await extensionApi.scripting.executeScript({
      target: { tabId: tab.id },
      func: showVideoChooser,
      args: [chooserCandidates],
    });
  } catch (err) {
    console.error("[Trigger Vid DL] failed:", err);
  }
});
