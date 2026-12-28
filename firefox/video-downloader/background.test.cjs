const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const { test } = require("node:test");
const { runInNewContext } = require("node:vm");

const source = readFileSync(join(__dirname, "background.js"), "utf8");

function loadBackground({ browser = "chrome", executeScript, fetch }) {
  const manifest = JSON.parse(
    readFileSync(join(__dirname, `manifest.${browser}.json`), "utf8"),
  );
  let onClick;
  let onMessage;
  const downloads = [];
  const errors = [];
  const warnings = [];
  const injections = [];
  const api = {
    runtime: {
      getManifest: () => manifest,
      onInstalled: { addListener() {} },
      onMessage: {
        addListener(listener) {
          onMessage = listener;
        },
      },
    },
    contextMenus: {
      onClicked: { addListener(listener) { onClick = listener; } },
    },
    scripting: {
      async executeScript(options) {
        injections.push({
          ...options,
          target: { ...options.target },
          args: options.args ? options.args.map((arg) => [...arg]) : options.args,
        });
        return executeScript(options);
      },
    },
    downloads: { async download(options) { downloads.push({ ...options }); } },
  };
  const namespaces = browser === "firefox" ? ["browser", "chrome"] : ["chrome"];
  runInNewContext(source, {
    URL,
    fetch,
    ...Object.fromEntries(namespaces.map((namespace) => [namespace, api])),
    console: {
      error: (...args) => errors.push(args),
      warn: (...args) => warnings.push(args),
    },
  });
  return { onClick, onMessage, downloads, errors, warnings, injections };
}

const candidate = (overrides = {}) => ({
  url: "https://example.com/video.mp4",
  playing: true,
  visible: true,
  area: 100,
  width: 1920,
  height: 1080,
  duration: 120,
  label: "",
  ...overrides,
});

const frameResult = (overrides = {}) => ({
  pageTitle: "Page title",
  candidates: [candidate()],
  ...overrides,
});

// Run the serialized extractor in its own frame, as scripting.executeScript does.
async function runWithVideo({
  currentSrc,
  src,
  sources = [],
  baseURI = "https://example.com/watch/",
}) {
  const video = {
    currentSrc,
    src: src ? new URL(src, baseURI).href : "",
    getAttribute: (name) => (name === "src" ? src : null),
    querySelectorAll: () =>
      sources.map((path) => ({
        src: new URL(path, baseURI).href,
        getAttribute: (name) => (name === "src" ? path : null),
      })),
    paused: !currentSrc,
    ended: false,
    readyState: currentSrc ? 4 : 0,
    videoWidth: 1920,
    videoHeight: 1080,
    duration: 65,
    getBoundingClientRect: () => ({ width: 800, height: 450 }),
  };
  const background = loadBackground({
    async executeScript({ func, args }) {
      if (args) return [];
      const result = await runInNewContext(`(${func})()`, {
        URL,
        location: { href: "https://example.com/watch/" },
        document: { baseURI, querySelectorAll: () => [video] },
        getComputedStyle: () => ({ opacity: "1" }),
      });
      return [{ frameId: 0, result }];
    },
  });
  await background.onClick({ menuItemId: "trigger-vid-dl" }, { id: 1, title: "Film" });
  assert.deepEqual(background.errors, []);
  return background;
}

test("only the selected source inherits playback and measured resolution", async () => {
  const { injections } = await runWithVideo({
    currentSrc: "https://example.com/watch/film_1080p.mp4",
    sources: ["film_720p.mp4", "film_1080p.mp4"],
  });
  const [current, alternative] = injections[1].args[0];
  assert.equal(current.playing, true);
  assert.equal(current.quality, "1920×1080");
  assert.equal(current.duration, 65);
  assert.equal(alternative.playing, false);
  assert.equal(alternative.quality, "720p");
  assert.equal(alternative.filename, "Film - 720p.mp4");
  assert.equal(alternative.duration, null);
});

test("relative video and source URLs resolve against the document base only", async () => {
  const url = "https://cdn.example.org/clips/film.webm";
  for (const attributes of [
    { currentSrc: url, src: "film.webm" },
    { currentSrc: "", sources: ["film.webm"] },
  ]) {
    const { downloads, injections } = await runWithVideo({
      baseURI: "https://cdn.example.org/clips/",
      ...attributes,
    });
    assert.equal(injections.length, 1);
    assert.deepEqual(downloads, [{ url, filename: "Film.webm", saveAs: true }]);
  }
});

for (const [name, browser] of [
  ["Firefox preserves the filename and container", "firefox"],
  ["Chrome includes the filename", "chrome"],
]) {
  test(name, async () => {
    const { onClick, downloads, errors, injections } = loadBackground({
      browser,
      executeScript: async () => [{ frameId: 0, result: frameResult() }],
    });

    const tab = { id: 1, title: "Page title" };
    const expected = {
      url: "https://example.com/video.mp4",
      filename: "Page title.mp4",
      saveAs: true,
    };
    if (browser === "firefox") {
      tab.cookieStoreId = "firefox-container-1";
      expected.cookieStoreId = tab.cookieStoreId;
    }
    await onClick({ menuItemId: "trigger-vid-dl", frameId: 0 }, tab);

    assert.deepEqual(errors, []);
    assert.deepEqual(downloads, [expected]);
    assert.equal(injections.length, 1);
    assert.deepEqual(injections[0].target, { tabId: 1, allFrames: true });
  });
}

test("finds a video inside a cross-origin iframe and uses the top-level title", async () => {
  const { onClick, downloads, errors } = loadBackground({
    executeScript: async () => [
      { frameId: 0, result: { pageTitle: "Transfixed – The Perfect Excuse – TS Tube", error: "no-video" } },
      {
        frameId: 7,
        result: frameResult({
          pageTitle: "Embedded Player",
          candidates: [
            candidate({
              url: "https://cdn.example.com/164379_720p.mp4/",
              width: 1280,
              height: 720,
            }),
          ],
        }),
      },
    ],
  });

  await onClick(
    { menuItemId: "trigger-vid-dl", frameId: 7 },
    { id: 1, title: "Transfixed – The Perfect Excuse – TS Tube" },
  );

  assert.deepEqual(errors, []);
  assert.deepEqual(downloads, [
    {
      url: "https://cdn.example.com/164379_720p.mp4/",
      filename: "Transfixed – The Perfect Excuse – TS Tube.mp4",
      saveAs: true,
    },
  ]);
});

test("offers a chooser with quality and metadata when multiple videos are found", async () => {
  let messageListener;
  const { onClick, onMessage, downloads, errors, injections } = loadBackground({
    executeScript: async (options) => {
      if (options.args) return [];
      return [
        {
          frameId: 0,
          result: {
            pageTitle: "Main Title",
            candidates: [
              candidate({
                url: "https://cdn.example.com/main_720p.mp4",
                playing: false,
                width: 1280,
                height: 720,
                area: 200000,
                duration: 65,
              }),
              candidate({
                url: "https://cdn.example.com/main_1080p.mp4",
                playing: true,
                width: 1920,
                height: 1080,
                area: 640000,
                duration: 65,
              }),
            ],
          },
        },
      ];
    },
  });
  messageListener = onMessage;

  await onClick(
    { menuItemId: "trigger-vid-dl", frameId: 0 },
    { id: 1, title: "Main Title" },
  );

  assert.deepEqual(errors, []);
  assert.deepEqual(downloads, []);
  assert.equal(injections.length, 2);

  const chooser = injections[1].args[0];
  assert.equal(chooser.length, 2);
  // Playing / higher-resolution candidate is listed first.
  assert.equal(chooser[0].url, "https://cdn.example.com/main_1080p.mp4");
  assert.equal(chooser[0].quality, "1920×1080");
  assert.equal(chooser[0].format, "MP4");
  assert.equal(chooser[0].duration, 65);
  assert.equal(chooser[0].filename, "Main Title - 1080p.mp4");
  assert.equal(chooser[1].filename, "Main Title - 720p.mp4");

  await new Promise((resolve, reject) => {
    const keepOpen = messageListener(
      {
        type: "trigger-vid-dl:download",
        url: chooser[1].url,
        filename: chooser[1].filename,
      },
      { tab: { id: 1, cookieStoreId: "firefox-container-1" } },
      (response) => {
        try {
          assert.equal(response.ok, true);
          resolve();
        } catch (err) {
          reject(err);
        }
      },
    );
    assert.equal(keepOpen, true);
  });

  assert.deepEqual(downloads, [
    {
      url: "https://cdn.example.com/main_720p.mp4",
      filename: "Main Title - 720p.mp4",
      saveAs: true,
      cookieStoreId: "firefox-container-1",
    },
  ]);
});

test("chooser uses anonymous HEAD and consistent, allowlisted extensions", async () => {
  const requests = [];
  const types = new Map([
    ["https://cdn.example/clip.MOV/", "video/webm"],
    ["https://cdn.example/one", "Video/WebM; codecs=vp9"],
    ["https://cdn.example/two.php", "video/webm"],
    ["https://cdn.example/three", "application/octet-stream"],
  ]);
  const { injections, onClick, errors } = loadBackground({
    executeScript: async ({ args }) => args ? [] : [{
      frameId: 0,
      result: frameResult({ candidates: Array.from(types.keys(), (url) => candidate({ url })) }),
    }],
    fetch: async (url, { method, credentials }) => {
      requests.push([url, method, credentials]);
      return { ok: true, headers: new Map([
        ["content-type", types.get(url)], ["content-length", "1234"],
      ]) };
    },
  });
  await onClick({ menuItemId: "trigger-vid-dl" }, { id: 1, title: "Film" });
  assert.deepEqual(errors, []);
  assert.deepEqual(requests, Array.from(types.keys(), (url) => [url, "HEAD", "omit"]));
  assert.deepEqual(injections[1].args[0].map((item) => [item.filename, item.format, item.size]), [
    ["Film - 1080p.mov", "MOV", 1234],
    ["Film - 1080p.webm", "WEBM", 1234],
    ["Film - 1080p (2).webm", "WEBM", 1234],
    ["Film - 1080p.mp4", "MP4", 1234],
  ]);
});

test("single downloads probe only unknown extensions and survive HEAD failure", async () => {
  for (const [path, type, filename] of [
    ["clip.webm", null, "Film.webm"],
    ["clip", "video/quicktime", "Film.mov"],
    ["protected", null, "Film.mp4"],
  ]) {
    const url = "https://cdn.example/" + path;
    const requests = [];
    const { onClick, downloads } = loadBackground({
      executeScript: async () => [{
        frameId: 0, result: frameResult({ candidates: [candidate({ url })] }),
      }],
      fetch: async (target, { method, credentials }) => {
        requests.push([target, method, credentials]);
        return { ok: !!type, headers: new Map([["content-type", type]]) };
      },
    });
    await onClick({ menuItemId: "trigger-vid-dl" }, { id: 1, title: "Film" });
    assert.deepEqual(requests, path === "clip.webm" ? [] : [[url, "HEAD", "omit"]]);
    assert.deepEqual(downloads, [{ url, filename, saveAs: true }]);
  }
});

test("deduplicates the same URL discovered in multiple frames", async () => {
  const { onClick, downloads } = loadBackground({
    executeScript: async () => [
      { frameId: 0, result: frameResult({ candidates: [candidate({ playing: false })] }) },
      {
        frameId: 4,
        result: frameResult({
          candidates: [candidate({ frameId: 4, playing: true })],
        }),
      },
    ],
  });

  await onClick({ menuItemId: "trigger-vid-dl", frameId: 4 }, { id: 1, title: "Page title" });

  assert.equal(downloads.length, 1);
});

test("does not download when no frame has a playable video", async () => {
  const { onClick, downloads, errors, warnings } = loadBackground({
    executeScript: async () => [
      { frameId: 0, result: { pageTitle: "Page title", error: "no-video" } },
      { frameId: 7, result: { pageTitle: "Embedded Player", error: "blob-url" } },
    ],
  });

  await onClick({ menuItemId: "trigger-vid-dl", frameId: 0 }, { id: 1, title: "Page title" });

  assert.deepEqual(downloads, []);
  assert.deepEqual(errors, []);
  assert.equal(warnings.length, 1);
  assert.match(String(warnings[0][1]), /blob/);
});

test("falls back to the top frame when all-frame injection fails", async () => {
  let calls = 0;
  const { onClick, downloads, warnings } = loadBackground({
    executeScript: async () => {
      calls += 1;
      if (calls === 1) throw new Error("Cannot access frame");
      return [{ frameId: 0, result: frameResult({ candidates: [candidate({ url: "https://example.com/top.mp4" })] }) }];
    },
  });

  await onClick({ menuItemId: "trigger-vid-dl", frameId: 0 }, { id: 1, title: "Page title" });

  assert.equal(calls, 2);
  assert.equal(warnings.length, 1);
  assert.equal(downloads[0].url, "https://example.com/top.mp4");
});
