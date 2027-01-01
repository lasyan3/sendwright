# Sendwright (prototype)

> Independent project, not affiliated with, endorsed by or sponsored by Kong Inc.
> "Insomnia" is a trademark of Kong Inc., mentioned here only to describe compatibility.

The goal of Sendwright is to be a lightweight, fast HTTP client: a native application in Rust and GPUI, without Chromium,
that opens Insomnia collections.

```powershell
cargo run --release -- "C:\path\to\export.yaml"
```

The file is added to the collections already open; you can also use "Open…" (Ctrl+O) or "New collection". `Ctrl+Enter` sends the request.
In Insomnia, export the collection in the **Insomnia v5** format (YAML).

## Supported

- Collections and folders, sub-environments, base → sub-environment → folders cascade.
- `{{ _.name }}` variables; inherited headers and authentication (Basic, Bearer, API key).
- Text/JSON, form, multipart and file bodies; redirects; session cookies; certificates from the Windows store.
- `insomnia.*` / `pm.*` scripts before and after the request (QuickJS): environments, `request`, `response`,
  `test`, `expect`, `sendRequest`, and `require` for chai, lodash, crypto-js, uuid, moment.

## Interface

- **Personal Workspace**: the root of the tree holds all the collections, reopened at startup. Right-click a collection for its
  environments, its authentication, to rename it, show its file or remove it (with or without deleting the file).
  A collection created in the application is a file in `%APPDATA%\sendwright\collections`.
- **Scripts of a collection**: opening a file that contains scripts shows a warning, since they run when a request is sent.
  "Scripts…" (right-click the collection) shows all of them: those of the collection, its folders and its requests.
  "History and security…" in the preferences turns all scripts off; requests are then sent without them, with a notice.
- **Console** (below the response): the requests sent by `sendRequest`, with their status, and what the scripts printed.
- **Limits**: each script has 30 s, `sendRequest` calls included, and 256 MB of memory. It can send 100 requests and print
  1 MB. A template that loops too long is refused. A script can still reach any server.
- **Environments**: the button next to the list adds, renames, copies, deletes and activates the sub-environments of the
  shown collection. Each collection remembers its active environment.
- **History** (below the response): the last runs of each request (20 by default), with their response; click one to show
  it again. "History and security…" in the preferences turns it off, sets what is kept and deletes it all.
- Open requests are tabs, vertical on the right or horizontal on top depending on the preferences; each keeps its last response. Middle-click or `Ctrl+W` to close,
  double-click to rename, drag to reorder within their collection. They are reopened at startup, except unsaved requests.
- Tabs are grouped by collection, under its name. A dot of the same tint marks that name
  and the collection in the tree.
- **Unsaved request**: `Ctrl+N`, or the "+" button of the tabs, opens a request in italics that can be sent without being added to the
  file. It uses the environment, headers and authentication of the shown collection. "Save to" chooses its collection and folder;
  `Ctrl+S` puts it at the root of its collection. It has no history, and a question is asked before losing it.
- Several requests can be sent at the same time; an indicator spins on their tab. Closing the tab does not stop the request:
  its response goes to the history. While a request is being sent it cannot be deleted, nor can its collection be removed or reloaded,
  and that collection's environments cannot be added or deleted.
- The application follows the light or dark setting of the system: Daylight theme in light mode, Nightlight in dark mode.
- In the tree, a folder has a band, a bold name and its number of requests.
- Variables are purple (amber in dark mode), or red if they are not found. Hovering shows their value and origin;
  clicking a variable in the URL edits it.
- **Params**: preview of the URL sent (without scripts and authentication) with a copy button, import of the parameters
  written in the URL, table or bulk editing (one line per entry).
- **Body**: multipart or URL-encoded form, GraphQL, JSON, XML, YAML, EDN, text, file or none.
  Changing the type updates the `Content-Type` header; a question is asked if the content cannot be converted.
  JSON, XML and YAML are colored. "Format" indents JSON and XML (the variables, for GraphQL); `Ctrl+Z` undoes it.
- **Files**: before a file or multipart body sends a file of this computer, a question shows its full path and the
  destination. It is not asked again for the same file, collection and destination (scheme, host and port), nor for a
  file just chosen with "Choose…". Only regular files, named by their full path, up to 200 MB per request.
- **Response**: colored according to its `Content-Type`; JSON and XML are indented. An HTML response has a "Preview"
  tab: a simplified rendering, without scripts or style sheets.
- **Auth**: API key, Basic, Bearer, inherited from the parent or none.
- **Headers**: as a table or in bulk. **Scripts**: pre-request and after response.
- **Env.**: as JSON or as a table, where each value is text or JSON (number, list, object…).
- **Left menu**: right-click, or the "…" button on hover, to add, rename, copy or delete.
  Deleting a folder can keep its content, moved one level up. Double-clicking a request renames it.
  Drag a request to reorder it or to move it to another folder or collection; the new place is highlighted.
  When the tree is sorted, only the folder or collection is chosen: the sorting gives the position.
  Collections and folders have their own authentication, which their requests inherit.
  Sorting is set in the "Personal Workspace" menu and applies to all collections, themselves included. It only changes the
  display: file order, name, or most recently sent requests first. The tree expands and scrolls to the shown request.
- A dot or a number marks the tabs that contain data (disabled entries are not counted).

## Preferences

The gear button (`Ctrl+,`) opens the preferences, saved on every change in
`%APPDATA%\sendwright\preferences.json` (`~/.config/sendwright/preferences.json` outside Windows):

- `tabs`: `"vertical"` (default) or `"horizontal"`, layout of the open requests.
- `response`: `"below"` (default) or `"beside"`, response below the request or to its right.
- `environment`: `"json"` (default) or `"table"`, how the environment is shown.
- `history`: `true` (default) or `false`, whether runs are written to disk. `historyRuns`: runs kept for each request
  (20 by default). `historyDays`: runs older than that are deleted (0, the default: no limit).
- `masked`: more names of headers, parameters and fields to hide from the history.
- `scripts`: `true` (default) or `false`, whether the scripts of the collections run.
- `workspace`: collection files, in the order they were added.
- `opened`: open requests, in tab order; `shown` marks the one on screen.
- `sort`: tree sorting (`"manual"` by default, `"name-asc"`, `"name-desc"` or `"recent"`).
- `collections`: for each file, the active environment, the collapsed state, when each request was last sent and the
  files accepted to be sent (`files`).

## Saving

Each change is saved to its collection's file half a second after the last input, including variables changed
by scripts (and so any tokens they store there). The status shows below the tree; `Ctrl+S` saves at once.
Fields unknown to the prototype are kept; YAML comments and formatting are not.
A question is asked if the file was changed elsewhere, or on quitting if something could not be saved
(for example an environment with invalid JSON).
Insomnia only sees the changes after the file is imported again.

## History

The history is in `%APPDATA%\sendwright\history` (`~/.config/sendwright/history` outside Windows), **unencrypted**. For each
run it keeps: the time, the method, the URL, the environment name, the status, the duration, the response headers and the
first 5 MB of the response body, the error message, the results of the tests, what the scripts printed and the method,
URL and status of the requests they sent. The body and the
headers of the request are not kept. Drafts have no history.

Secrets are replaced by `[masked]` before a run is written:

- the `Authorization`, `Cookie`, `Set-Cookie` and API key headers, and the usual token headers (`X-Auth-Token`…);
- parameters of a URL such as `api_key`, `access_token` or `signature`, and the password of `user:password@host`;
- fields such as `access_token`, `refresh_token`, `client_secret` or `password` of a JSON or form body;
- the API key of the request, whatever its name, and the names listed in "History and security…" (`masked` in the
  preferences);
- every other appearance of these values, in the response body, the logs, the test results and the error message, when
  they are at least 6 characters long.

This cannot find every secret: one under an unusual name, in XML or HTML, transformed by the server, or only printed by a
script without being sent is written as is. The response shown just after sending is complete; the one read back from the
history is the masked one. Runs written by earlier versions are not rewritten: delete them if needed.

Deleting a request, or the file of a collection, clears its history. **"Remove from the list" keeps it.** "History and
security…" in the preferences can delete the whole history, turn it off, and limit the number and the age of the runs; the
limits are applied again at each start. If the preferences file is unreadable, nothing new is written and no script runs.

## Limitations

- Requests and folders cannot be moved; only requests can be copied.
- Global environments are not read. A request being sent cannot be cancelled.
- The history does not keep the body or headers that were sent.
- Insomnia `{% … %}` tags (`response`, `uuid`, `now`…), OAuth, Digest, NTLM, AWS and client certificates
  are not supported: sending fails with a message, except for client certificates, which are ignored.
- A header redefined closer to the request replaces the parent's; Insomnia joins some values with a comma.
- The display of a response is limited to 5 MB.

## Versions

The version is set only in `Cargo.toml` (currently 0.4.0) and follows [semantic versioning](https://semver.org). It shows in the window title, at the bottom of
the preferences, in the properties of the executable and in the `User-Agent` header.

Each new version tag runs the tests and builds the Windows and Linux releases on GitHub
(`.github/workflows/release.yml`); the workflow can also be started by hand from the "Actions" tab. The files can be downloaded from the run's page, under "Artifacts".

To publish a version, set it in `Cargo.toml`, commit, then push the matching tag (`git tag v0.4.0`, `git push origin v0.4.0`):
the same workflow creates a GitHub release with the zipped Windows executable, the Linux AppImage and the Linux `.tar.gz`.
Its description is `release-notes/<tag>.md`, followed by the list of changes generated by GitHub.

## Linux

The packages are for x86-64 distributions with glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36…), under Wayland or X11.
They use the graphics drivers, `libxcb`, `libxkbcommon` and `libxkbcommon-x11` of the system.

- **AppImage**: a single file to make executable (`chmod +x sendwright-*.AppImage`) and run.
- **`.tar.gz`**: the executable with its icon and menu entry. To install it for the current user:
  `tar -xzf sendwright-*.tar.gz --strip-components=1 -C ~/.local` (`~/.local/bin` must be in the `PATH`).

To build them, install the packages listed in the `linux` job of the workflow, then run `cargo build --release --locked` and
`tools/package-linux.sh`, which writes to `dist`.

After changing the dependencies, `node tools/third-party-licenses.mjs` updates `THIRD-PARTY-LICENSES.txt` for both systems.

## Code

`src/model.rs` import · `src/render.rs` variables · `src/format.rs` indentation · `src/script.rs` and `assets/js/prelude.js` scripts ·
`src/save.rs` saving · `src/history.rs` history · `src/prefs.rs` preferences · `src/tree.rs` tree and sorting · `src/edit.rs` body types, authentication and URL import · `src/http.rs` sending · `src/pipeline.rs` steps of a run · `src/vars.rs` value of the displayed variables ·
`src/main.rs` interface · `src/workspace.rs` collections and autosave · `src/environments.rs` environments · `src/runs.rs` sending and history · `src/drafts.rs` unsaved requests · `src/sidebar.rs` left menu · `src/table.rs` name / value table · `src/input.rs` fields with variables · `src/look.rs` badges, icons and indicators · `src/theme.rs` and `assets/theme.json` theme and panels · `tests/end_to_end.rs` tests.

`assets/icon/icon.svg` is the original icon; `icon.ico` is made from it (16 to 256 px) and `build.rs` embeds it in the executable, along with the version.

`assets/js/*.js` (except `prelude.js`) are the npm libraries of the same name, bundled with esbuild.

## Code signing policy

Releases are not signed yet. See the [code signing policy](CODE_SIGNING_POLICY.md), which also covers team roles, privacy and uninstalling.

## License

[Apache-2.0](LICENSE). See [NOTICE](NOTICE) for credits and [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt) for the
licenses of the bundled libraries. Ship these three files with any binary.
After changing dependencies, run `node tools/third-party-licenses.mjs`.

If `%APPDATA%\insomnia-lite` (the application's former name) exists and `%APPDATA%\sendwright` does not, it stays in use.
