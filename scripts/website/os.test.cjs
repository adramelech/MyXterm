// Tests for website/assets/os.js (the visitor's own system first among the download buttons), with a tiny fake DOM.
// Run: node --test scripts/website/os.test.cjs
"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const SRC = fs.readFileSync(path.join(__dirname, "..", "..", "website", "assets", "os.js"), "utf8");

function el(tag, attrs = {}) {
  const node = {
    tagName: tag, attrs: { ...attrs }, children: [], parent: null, hidden: false, textContent: "", id: attrs.id || "",
    classList: {
      set: new Set((attrs.class || "").split(/\s+/).filter(Boolean)),
      add(c) { this.set.add(c); },
      contains(c) { return this.set.has(c); },
    },
    get firstChild() { return this.children[0] || null; },
    setAttribute(k, v) { this.attrs[k] = v; },
    appendChild(c) { return this.insertBefore(c, null); },
    insertBefore(c, ref) {
      if (c === ref) return c;
      if (c.parent) c.parent.children.splice(c.parent.children.indexOf(c), 1);
      const at = ref ? this.children.indexOf(ref) : -1;
      if (at < 0) this.children.push(c); else this.children.splice(at, 0, c);
      c.parent = this;
      return c;
    },
    querySelectorAll(sel) {
      const m = /^a\[data-os="([a-z]+)"\]$/.exec(sel);
      return this.children.filter((c) => m && c.tagName === "a" && c.attrs["data-os"] === m[1]);
    },
  };
  return node;
}

// Runs os.js against a page with one button group; returns the group and the document.
function run(platform, userAgent, buttons) {
  const group = el("div", { "data-os-downloads": "" });
  for (const [osName, label] of buttons) {
    const a = el("a", { "data-os": osName, class: "btn btn-os" });
    a.label = label;
    group.appendChild(a);
  }
  const body = el("body");
  const document = {
    body,
    querySelectorAll: (sel) => (sel === "[data-os-downloads]" ? [group] : []),
    getElementById: (id) => body.children.find((c) => c.id === id) || null,
    createElement: (tag) => el(tag),
  };
  const navigator = { platform, userAgent };
  vm.runInNewContext(SRC, { document, navigator, JSON });
  return { group, document };
}

const THREE = [["windows", "Windows"], ["macos", "macOS"], ["linux", "Linux"]];
const order = (group) => group.children.map((c) => c.label);
const primary = (group) => group.children.filter((c) => c.classList.contains("btn-primary")).map((c) => c.label);

test("Windows, macOS and Linux visitors get their own button first and primary", () => {
  for (const [platform, ua, want] of [
    ["Win32", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)", "Windows"],
    ["MacIntel", "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)", "macOS"],
    ["Linux x86_64", "Mozilla/5.0 (X11; Linux x86_64)", "Linux"],
  ]) {
    const { group, document } = run(platform, ua, THREE);
    assert.equal(order(group)[0], want, platform);
    assert.deepEqual(primary(group), [want], platform);
    assert.equal(order(group).length, 3, "every button stays on the page");
    assert.ok(document.getElementById("os-detected"), "the screen-reader note exists");
  }
});

test("phones and unknown systems keep the page order and no primary button", () => {
  for (const [platform, ua] of [
    ["Linux armv8l", "Mozilla/5.0 (Linux; Android 14; Pixel 8)"],
    ["iPhone", "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)"],
    ["", "Mozilla/5.0 (PlayStation 5)"],
  ]) {
    const { group } = run(platform, ua, THREE);
    assert.deepEqual(order(group), ["Windows", "macOS", "Linux"], ua);
    assert.deepEqual(primary(group), [], ua);
  }
});

test("two macOS buttons (Apple silicon and Intel) both move to the front, in page order", () => {
  const buttons = [["windows", "Windows"], ["macos", "Apple silicon"], ["macos", "Intel"], ["linux", "Linux"]];
  const { group } = run("MacIntel", "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)", buttons);
  assert.deepEqual(order(group), ["Apple silicon", "Intel", "Windows", "Linux"]);
  assert.deepEqual(primary(group), ["Apple silicon", "Intel"]);
});
