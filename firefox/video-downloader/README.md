# Video Downloader Extension

A Firefox and Chrome extension that downloads videos from web pages while preserving the browser session's authentication cookies. Firefox Container tabs are also supported.

## Features

- Adds **Trigger Vid DL** to the page and video context menus
- Searches every frame (including cross-origin embeds) for a `<video>` element
- Checks `currentSrc`, `src`, and all `<source>` elements
- Prefers a playing, visible, non-`blob:` video when several are present
- Shows an in-page chooser when multiple downloadable videos are found, with filename, quality/resolution, format, duration, playing state, and file size when the server reports `Content-Length`
- Generates a sanitized filename from the top-level page title in both Firefox and Chrome
- Opens the browser's Save As dialog
- Uses a recognized URL extension first, then a known media `Content-Type`, and finally `.mp4`
- Uses the active browser profile's authentication cookies for downloads
- Preserves the Firefox Container cookie store when applicable

On players that only attach the video URL after playback starts (such as embedded players on `tscult.com`), press play on the video first, then invoke **Trigger Vid DL**.

The source must be a directly downloadable URL. DRM-protected media and `blob:` URLs are not supported, and downloading an HLS playlist (`.m3u8`) does not combine its segments.

## Source layout

- `background.js`: shared extension logic
- `manifest.firefox.json`: Firefox Manifest V3 configuration
- `manifest.chrome.json`: Chrome Manifest V3 configuration
- `dist/firefox`: generated Firefox directory for temporary loading
- `dist/chrome`: generated Chrome directory for unpacked loading
- `dist/packages`: generated packaged artifacts

The browser manifests are kept separate because Firefox uses `background.scripts` and Gecko-specific settings, while Chrome uses an extension service worker. The shared JavaScript selects the available `browser` or `chrome` API namespace at runtime.

## Building

The build requires `zip` and Node.js with `npx`. Mozilla's `web-ext` is invoked through `npx`.

```bash
# Build both browsers
make build

# Or build one browser
make build-firefox
make build-chrome

# Only prepare directories for development loading
make prepare-firefox
make prepare-chrome

# Remove generated files
make clean
```

`make build` creates:

- `dist/packages/video-downloader-firefox.xpi`
- `dist/packages/video-downloader-chrome.zip`

## Development installation

### Firefox

1. Run `make prepare-firefox`.
2. Open `about:debugging`.
3. Select **This Firefox**, then **Load Temporary Add-on**.
4. Select `dist/firefox/manifest.json`.

The temporary extension remains installed until Firefox restarts. Permanent installation in regular Firefox requires a Mozilla-signed XPI. Developer Edition, Nightly, and ESR can load unsigned packages when signature enforcement is disabled.

### Chrome

1. Run `make prepare-chrome`.
2. Open `chrome://extensions`.
3. Enable **Developer mode**.
4. Select **Load unpacked** and choose `dist/chrome`.

The ZIP is intended for Chrome Web Store submission or distribution workflows; Chrome's development loader expects the unpacked directory rather than the ZIP.

## Usage

1. Navigate to a page containing a video. If the player needs a play click to load its `<video>` URL, press play first and wait for the video to start.
2. Right-click the page or video.
3. Select **Trigger Vid DL**.
4. If the chooser appears, select a video.
5. Choose the destination in the Save As dialog.

The extension sends cookie-free `HEAD` requests to check file sizes in the chooser and identify unknown formats. If a server requires authentication or rejects `HEAD`, the size may be missing. The download still uses your browser session.

Both browsers pre-fill the sanitized page-title filename. In Chrome, supplying a filename resets the Save As dialog to the default Downloads directory instead of remembering the last-used directory.

If no playable video is found, the extension logs a warning to its background console (for example, when the player has not started yet or only exposes a `blob:` URL).

## Permissions

- `contextMenus`: add the right-click action
- `downloads`: start the download
- `scripting`: inspect the page DOM after the user invokes the action
- `activeTab`: grant access to the selected tab
- `host_permissions` (`<all_urls>`): inspect video elements inside cross-origin iframes such as embedded players
- `cookies` (Firefox only): associate downloads with Firefox Container cookie stores
