const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const { test } = require("node:test");
const { runInNewContext } = require("node:vm");

const source = readFileSync(join(__dirname, "background.js"), "utf8");

function loadBackground({ browser = "chrome", executeScript }) {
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
