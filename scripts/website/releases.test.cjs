// Fixture tests for website/assets/releases.js (release selection for the download buttons).
// Run: node --test scripts/website/releases.test.cjs
"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const path = require("node:path");
const r = require(path.join(__dirname, "..", "..", "website", "assets", "releases.js"));

const DL = "https://github.com/adramelech/MyXterm/releases/download/";
const asset = (tag, name, extra = {}) => ({ name, size: 1000, browser_download_url: DL + tag + "/" + name, ...extra });
const rel = (tag, date, prerelease, names) => ({
  tag_name: tag, name: tag, prerelease, draft: false, published_at: date,
  html_url: "https://github.com/adramelech/MyXterm/releases/tag/" + tag,
  assets: names.map((n) => asset(tag, n)),
});

test("card summary: no file, some files, all files, error", () => {
  const mac = ["mac-arm", "mac-intel"];
  const win = ["win-zip", "win-msi"];
  const p = r.plan([rel("v0.4.0-rc.1", "2027-02-01T00:00:00Z", true, ["myxterm-windows-x86_64-v0.4.0-rc.1.zip"])]);
  assert.deepEqual(r.cardSummary(mac, p), { kind: "empty", available: [], missing: mac });
  assert.deepEqual(r.cardSummary(win, p), { kind: "some", available: ["win-zip"], missing: ["win-msi"] });
  const full = r.plan([rel("v0.4.0", "2027-01-01T00:00:00Z", false, ["myxterm-windows-x86_64-v0.4.0.zip", "myxterm-windows-x86_64-v0.4.0.msi"])]);
  assert.equal(r.cardSummary(win, full).kind, "all");
  assert.equal(r.cardSummary(win, r.plan(null, new Error("x"))).kind, "error");
});

test("stable plus a newer preview: buttons come from the stable", () => {
  const p = r.plan([
    rel("preview-abc", "2027-02-01T00:00:00Z", true, ["myxterm-windows-x86_64-abc.zip"]),
    rel("v0.4.0", "2027-01-01T00:00:00Z", false, ["myxterm-windows-x86_64-v0.4.0.zip", "myxterm-macos-arm64-v0.4.0.dmg"]),
  ]);
  assert.equal(p.slots["win-zip"].kind, "stable");
  assert.equal(p.slots["win-zip"].release.tag_name, "v0.4.0");
  assert.equal(p.slots["mac-arm"].kind, "stable");
  assert.equal(p.stable.tag_name, "v0.4.0");
});

test("API order is not trusted: sorted by published_at", () => {
  const p = r.plan([
    rel("v0.4.0", "2027-01-01T00:00:00Z", false, ["myxterm-windows-x86_64-v0.4.0.zip"]),
    rel("v0.5.0", "2027-03-01T00:00:00Z", false, ["myxterm-windows-x86_64-v0.5.0.zip"]),
  ]);
  assert.equal(p.slots["win-zip"].release.tag_name, "v0.5.0");
});

test("stable lacks a file: that slot falls back to the newest release candidate that has it, never a preview build", () => {
  const p = r.plan([
    rel("preview-new", "2027-02-03T00:00:00Z", true, ["myxterm-linux-x86_64-preview-new.tar.gz", "myxterm-0.0.0-1.x86_64.rpm"]),
    rel("v0.5.0-rc.2", "2027-02-02T00:00:00Z", true, ["myxterm-linux-x86_64-v0.5.0-rc.2.tar.gz"]),
    rel("v0.5.0-rc.1", "2027-02-01T00:00:00Z", true, ["myxterm-linux-x86_64-v0.5.0-rc.1.tar.gz", "myxterm_0.5.0~rc.1_amd64.deb"]),
    rel("v0.4.0", "2027-01-01T00:00:00Z", false, ["myxterm-windows-x86_64-v0.4.0.zip"]),
  ]);
  assert.equal(p.slots["win-zip"].kind, "stable");
  assert.equal(p.slots["tar"].kind, "candidate");
  assert.equal(p.slots["tar"].release.tag_name, "v0.5.0-rc.2");
  assert.equal(p.slots["deb"].release.tag_name, "v0.5.0-rc.1");
  assert.equal(p.slots["rpm"].kind, "none", "only the preview build has an .rpm: no button");
  assert.equal(p.candidate.tag_name, "v0.5.0-rc.2");
  assert.equal(p.preview.tag_name, "preview-new");
});

test("today's shape: no stable, release candidates and newer preview builds: every button is the newest RC", () => {
  const files = (tag, ver) => [
    `myxterm-windows-x86_64-${tag}.zip`, `myxterm-windows-x86_64-${tag}.msi`, `myxterm-macos-arm64-${tag}.zip`,
    `myxterm-macos-arm64-${tag}.dmg`, `myxterm_${ver}_amd64.deb`, `myxterm-${ver}-1.x86_64.rpm`,
    `MyXterm-${ver}-x86_64.AppImage`, `myxterm-linux-x86_64-${tag}.tar.gz`, "SHA256SUMS"];
  const p = r.plan([
    rel("preview-00d19e5", "2026-12-04T15:47:35Z", true, files("preview-00d19e5", "0.0.0-dev+00d19e5")),
    rel("preview-83fc742", "2026-12-04T15:04:36Z", true, files("preview-83fc742", "0.0.0-dev+83fc742")),
    rel("v0.1.0-rc.5", "2026-12-04T13:32:55Z", true, files("v0.1.0-rc.5", "0.1.0-rc.5")),
    rel("preview-eb682bd", "2026-12-04T12:53:30Z", true, files("preview-eb682bd", "0.0.0-dev+eb682bd")),
    rel("v0.1.0-rc.4", "2026-12-04T10:51:02Z", true, files("v0.1.0-rc.4", "0.1.0-rc.4")),
  ]);
  assert.equal(p.stable, null);
  assert.equal(p.candidate.tag_name, "v0.1.0-rc.5");
  for (const [slot, s] of Object.entries(p.slots)) {
    if (slot === "mac-intel") { assert.equal(s.kind, "none", slot); continue; }
    assert.equal(s.kind, "candidate", slot);
    assert.equal(s.release.tag_name, "v0.1.0-rc.5", slot);
  }
  assert.equal(p.preview.tag_name, "preview-00d19e5");
  assert.equal(p.previewSlots["win-msi"].kind, "preview");
  assert.equal(p.previewSlots["win-msi"].asset.name, "myxterm-windows-x86_64-preview-00d19e5.msi");
  assert.equal(r.sumsAsset(p.preview).name, "SHA256SUMS");
  // the preview list shows all eight packages of that build (SHA256SUMS is linked separately)
  assert.deepEqual(r.previewFiles(p.preview).map((a) => a.name), files("preview-00d19e5", "0.0.0-dev+00d19e5").slice(0, 8));
});

test("preview builds only: no button at all; the preview section has them", () => {
  const p = r.plan([rel("preview-2396081", "2026-11-28T15:05:54Z", true, ["myxterm-windows-x86_64-preview-2396081.zip", "SHA256SUMS"])]);
  assert.equal(p.stable, null);
  assert.equal(p.candidate, null);
  for (const [slot, s] of Object.entries(p.slots)) assert.equal(s.kind, "none", slot);
  assert.equal(r.cardSummary(["win-zip", "win-msi"], p).kind, "empty");
  assert.equal(p.previewSlots["win-zip"].kind, "preview");
  assert.equal(p.previewSlots["win-msi"].kind, "none");
});

test("a preview build is recognised by its tag only", () => {
  assert.equal(r.isPreviewBuild({ tag_name: "preview-abc1234" }), true);
  assert.equal(r.isPreviewBuild({ tag_name: "v0.1.0-rc.5", name: "Preview of 0.1" }), false);
  assert.equal(r.isPreviewBuild({ tag_name: "v1-preview-x" }), false);
  assert.equal(r.isPreviewBuild({}), false);
  assert.equal(r.isPreviewBuild(null), false);
});

test("arm64-only Linux packages never fill the x64 slots", () => {
  const p = r.plan([rel("v1", "2027-01-01T00:00:00Z", false, [
    "myxterm_1.0_arm64.deb", "myxterm-1.0-1.aarch64.rpm", "MyXterm-1.0-aarch64.AppImage", "myxterm-linux-arm64-v1.tar.gz",
    "myxterm-macos-arm64-v1.dmg",
  ])]);
  for (const slot of ["deb", "rpm", "appimage", "tar", "mac-intel", "win-zip"]) assert.equal(p.slots[slot].kind, "none", slot);
  assert.equal(p.slots["mac-arm"].kind, "stable");
});

test("x64 macOS file is not offered as Apple silicon and vice versa", () => {
  const p = r.plan([rel("v1", "2027-01-01T00:00:00Z", false, ["myxterm-macos-x86_64-v1.zip"])]);
  assert.equal(p.slots["mac-arm"].kind, "none");
  assert.equal(p.slots["mac-intel"].asset.name, "myxterm-macos-x86_64-v1.zip");
});

test("symbol and debug archives are not picked", () => {
  const p = r.plan([rel("v1", "2027-01-01T00:00:00Z", false, [
    "myxterm-macos-arm64-v1-dSYM.zip", "myxterm-windows-x86_64-v1-pdb.zip", "myxterm-windows-x86_64-v1-symbols.zip",
    "myxterm-dbgsym_1.0_amd64.deb", "myxterm-linux-x86_64-v1-debug.tar.gz",
  ])]);
  for (const s of Object.values(p.slots)) assert.equal(s.kind, "none");
});

test("dmg preferred over zip in the same release", () => {
  const p = r.plan([rel("v1", "2027-01-01T00:00:00Z", false, ["myxterm-macos-arm64-v1.zip", "myxterm-macos-arm64-v1.dmg"])]);
  assert.equal(p.slots["mac-arm"].asset.name, "myxterm-macos-arm64-v1.dmg");
});

test("API error or rate limit: every slot is an error, none says not released", () => {
  for (const err of [Object.assign(new Error("HTTP 403"), { status: 403, rateLimited: true }), new TypeError("Failed to fetch")]) {
    const p = r.plan(null, err);
    for (const s of Object.values(p.slots)) assert.equal(s.kind, "error");
    for (const s of Object.values(p.previewSlots)) assert.equal(s.kind, "error");
  }
});

test("asset URLs outside this repository's release downloads are ignored", () => {
  const evil = { tag_name: "v9", prerelease: false, published_at: "2027-01-01T00:00:00Z", assets: [
    { name: "myxterm-windows-x86_64-v9.zip", browser_download_url: "https://evil.example/x.zip" },
    { name: "myxterm-macos-arm64-v9.dmg", browser_download_url: "https://github.com/someone/else/releases/download/v9/a.dmg" },
  ] };
  const p = r.plan([evil]);
  for (const s of Object.values(p.slots)) assert.equal(s.kind, "none");
});

test("drafts are skipped and markup in names is kept as plain data", () => {
  const draft = { ...rel("v2", "2027-05-01T00:00:00Z", false, ["myxterm-windows-x86_64-v2.zip"]), draft: true };
  const odd = rel("v1", "2027-01-01T00:00:00Z", false, ["myxterm-windows-x86_64-v1.zip"]);
  odd.name = "<img src=x onerror=alert(1)>";
  const p = r.plan([draft, odd]);
  assert.equal(p.slots["win-zip"].release.tag_name, "v1");
  assert.equal(p.stable.name, "<img src=x onerror=alert(1)>"); // rendered with textContent by the page
});

test("SHA-256 only from a well-formed GitHub digest", () => {
  assert.equal(r.sha256({ digest: "sha256:" + "a".repeat(64) }), "a".repeat(64));
  assert.equal(r.sha256({ digest: "md5:abc" }), "");
  assert.equal(r.sha256({}), "");
});

test("UI strings: every key used in the script exists in STRINGS", () => {
  const src = require("node:fs").readFileSync(path.join(__dirname, "..", "..", "website", "assets", "releases.js"), "utf8");
  const used = new Set([...src.matchAll(/\b(?:t|parts)\("([a-z0-9_]+)"/g)].map((m) => m[1]));
  assert.ok(used.size > 20);
  for (const k of used) assert.ok(Object.prototype.hasOwnProperty.call(r.STRINGS, k), "missing STRINGS key " + k);
  // and no key is left over (plural forms are looked up by name)
  for (const k of Object.keys(r.STRINGS)) if (!k.startsWith("entries_")) assert.ok(used.has(k), "unused STRINGS key " + k);
});

test("UI strings: page strings override, unknown keys are ignored, placeholders are filled", () => {
  try {
    r.setStrings({ download: "Скачать", latest_release: "Последний релиз: {name}", bogus: "x", date: "{d}.{m}.{y}",
      size_units: "Б КБ МБ ГБ", decimal_separator: "," }, "ru");
    assert.equal(r.t("download"), "Скачать");
    assert.equal(r.t("latest_release", { name: "v1" }), "Последний релиз: v1");
    assert.equal(r.t("no_files"), "No files attached.", "a key the page does not give stays English");
    assert.equal(r.t("bogus"), "bogus");
    assert.equal(r.day("2026-11-28T10:00:00Z"), "28.11.2026");
    assert.equal(r.size(1536 * 1024), "1,5 МБ");
    const node = { nodeType: 1 };
    assert.deepEqual(r.parts("use_build", { link: node }), ["Use ", node, "."]);
  } finally {
    r.setStrings(null, "en");
  }
  assert.equal(r.t("download"), "Download");
  assert.equal(r.day("2026-11-28T10:00:00Z"), "2026-11-28");
});

test("UI strings: plural forms follow the page language", () => {
  try {
    r.setStrings({ entries_one: "{n} запись", entries_few: "{n} записи", entries_many: "{n} записей" }, "ru");
    assert.equal(r.t(r.plural(1), { n: "1" }), "1 запись");
    assert.equal(r.t(r.plural(3), { n: "3" }), "3 записи");
    assert.equal(r.t(r.plural(5), { n: "5" }), "5 записей");
    assert.equal(r.t(r.plural(21), { n: "21" }), "21 запись");
  } finally {
    r.setStrings(null, "en");
  }
  assert.match(r.t(r.plural(1), { n: "1" }), /^1 entry /);
  assert.match(r.t(r.plural(2), { n: "2" }), /^2 entries /);
});

test("macOS: the Intel button takes the x86_64 package and the Apple silicon button the arm64 one (ADR-0013)", () => {
  const p = r.plan([
    rel("v0.1.0", "2026-12-06T00:00:00Z", false, [
      "myxterm-macos-arm64-v0.1.0.dmg", "myxterm-macos-arm64-v0.1.0.zip",
      "myxterm-macos-x86_64-v0.1.0.dmg", "myxterm-macos-x86_64-v0.1.0.zip",
    ]),
  ]);
  assert.equal(p.slots["mac-arm"].asset.name, "myxterm-macos-arm64-v0.1.0.dmg");
  assert.equal(p.slots["mac-intel"].asset.name, "myxterm-macos-x86_64-v0.1.0.dmg");
  const armOnly = r.plan([rel("v0.1.0", "2026-12-06T00:00:00Z", false, ["myxterm-macos-arm64-v0.1.0.dmg"])]);
  assert.equal(armOnly.slots["mac-intel"].kind, "none", "an Apple silicon package is never offered for Intel");
});

test("a patch release replaces the previous stable one on every button, whatever order the API lists them in (0.1.1)", () => {
  const files = (tag, ver) => [
    `myxterm-windows-x86_64-${tag}.zip`, `myxterm-windows-x86_64-${tag}.msi`, `myxterm-macos-arm64-${tag}.zip`,
    `myxterm-macos-arm64-${tag}.dmg`, `myxterm-macos-x86_64-${tag}.zip`, `myxterm-macos-x86_64-${tag}.dmg`,
    `myxterm_${ver}_amd64.deb`, `myxterm-${ver}-1.x86_64.rpm`, `MyXterm-${ver}-x86_64.AppImage`,
    `myxterm-linux-x86_64-${tag}.tar.gz`, "SHA256SUMS"];
  const list = [
    rel("v0.1.0", "2026-12-06T00:00:00Z", false, files("v0.1.0", "0.1.0")),
    rel("v0.1.1", "2026-12-07T12:00:00Z", false, files("v0.1.1", "0.1.1")),
    rel("v0.1.0-rc.5", "2026-12-04T13:32:55Z", true, files("v0.1.0-rc.5", "0.1.0-rc.5")),
  ];
  for (const order of [list, [...list].reverse()]) {
    const p = r.plan(order);
    assert.equal(p.stable.tag_name, "v0.1.1");
    for (const [slot, s] of Object.entries(p.slots)) {
      if (s.kind === "none") continue;
      assert.equal(s.release.tag_name, "v0.1.1", slot);
    }
    assert.equal(p.slots["mac-intel"].asset.name, "myxterm-macos-x86_64-v0.1.1.dmg");
  }
});

test("a second patch release replaces both earlier stable ones on every button (0.1.2)", () => {
  const files = (tag, ver) => [
    `myxterm-windows-x86_64-${tag}.zip`, `myxterm-windows-x86_64-${tag}.msi`, `myxterm-macos-arm64-${tag}.zip`,
    `myxterm-macos-arm64-${tag}.dmg`, `myxterm-macos-x86_64-${tag}.zip`, `myxterm-macos-x86_64-${tag}.dmg`,
    `myxterm_${ver}_amd64.deb`, `myxterm-${ver}-1.x86_64.rpm`, `MyXterm-${ver}-x86_64.AppImage`,
    `myxterm-linux-x86_64-${tag}.tar.gz`, "SHA256SUMS"];
  const list = [
    rel("v0.1.1", "2026-12-07T12:00:00Z", false, files("v0.1.1", "0.1.1")),
    rel("v0.1.2", "2026-12-12T12:00:00Z", false, files("v0.1.2", "0.1.2")),
    rel("v0.1.0", "2026-12-06T00:00:00Z", false, files("v0.1.0", "0.1.0")),
  ];
  for (const order of [list, [...list].reverse()]) {
    const p = r.plan(order);
    assert.equal(p.stable.tag_name, "v0.1.2");
    for (const [slot, s] of Object.entries(p.slots)) {
      if (s.kind === "none") continue;
      assert.equal(s.release.tag_name, "v0.1.2", slot);
    }
    assert.equal(p.slots["win-msi"].asset.name, "myxterm-windows-x86_64-v0.1.2.msi");
    assert.equal(p.slots["deb"].asset.name, "myxterm_0.1.2_amd64.deb");
    assert.equal(p.slots["mac-intel"].asset.name, "myxterm-macos-x86_64-v0.1.2.dmg");
  }
});
