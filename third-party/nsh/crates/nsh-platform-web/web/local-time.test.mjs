// The page's answers for Intl's default zone (`timeZoneName`), local time's
// offset (`localOffset`), locale writing direction (`rightToLeft`) and
// regional settings (`regional`):
// `node --test crates/nsh-platform-web/web/local-time.test.mjs`.

import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

const source = await readFile(new URL("nsh.js", import.meta.url), "utf8");
// These helpers are not exported; the page uses them internally and as wasm imports.
const { localOffset, regional, rightToLeft, timeZoneName } = await import(
  `data:text/javascript,${encodeURIComponent(
    `${source}\nexport { localOffset, regional, rightToLeft, timeZoneName };`,
  )}`
);

/** Runs `f` with the process in time zone `zone` (node follows `TZ` as it changes). */
function inZone(zone, f) {
  const before = process.env.TZ;
  process.env.TZ = zone;
  try {
    f();
  } finally {
    if (before === undefined) delete process.env.TZ;
    else process.env.TZ = before;
  }
}

/** Runs `f` with `Intl.Locale` replaced by `Locale`. */
function withLocale(Locale, f) {
  const before = Intl.Locale;
  Intl.Locale = Locale;
  try {
    f();
  } finally {
    Intl.Locale = before;
  }
}

test("the zone is the one the browser runs in", () => {
  for (const zone of ["Asia/Shanghai", "America/New_York"]) {
    inZone(zone, () => assert.equal(timeZoneName(), zone));
  }
  inZone("UTC", () => assert.ok(["UTC", "Etc/UTC"].includes(timeZoneName()), timeZoneName()));
});

test("the offset is local time's at that moment, east of UTC", () => {
  const winter = Date.UTC(2026, 0, 15);
  const summer = Date.UTC(2026, 6, 15);
  inZone("Asia/Shanghai", () => assert.equal(localOffset(winter), 8 * 3600));
  inZone("America/New_York", () => {
    assert.equal(localOffset(winter), -5 * 3600);
    assert.equal(localOffset(summer), -4 * 3600);
  });
  inZone("UTC", () => assert.equal(localOffset(winter), 0));
});

test("rightToLeft recognizes right-to-left languages and lets the script win", () => {
  for (const locale of ["ar", "he", "fa", "ur"]) {
    assert.equal(rightToLeft(locale), true, locale);
  }
  for (const locale of ["en", "tr", "zh-CN"]) {
    assert.equal(rightToLeft(locale), false, locale);
  }
  assert.equal(rightToLeft("az-Arab"), true);
  assert.equal(rightToLeft("az-Latn"), false);
});

test("rightToLeft falls back to the script list when Intl.Locale has no text info", () => {
  const RealLocale = Intl.Locale;
  withLocale(
    function (tag) {
      const real = new RealLocale(tag);
      return { maximize: () => real.maximize() };
    },
    () => {
      assert.equal(rightToLeft("ar"), true);
      assert.equal(rightToLeft("he"), true);
      assert.equal(rightToLeft("en"), false);
    },
  );
});

test("rightToLeft falls back to the language list when Intl.Locale throws", () => {
  withLocale(
    function () {
      throw new RangeError("unsupported");
    },
    () => {
      assert.equal(rightToLeft("ar-EG"), true);
      assert.equal(rightToLeft("iw"), true);
      assert.equal(rightToLeft("en-US"), false);
      assert.equal(rightToLeft("arn"), false);
    },
  );
});

test("regional maximizes the locale and reads its hour cycle", () => {
  const de = regional("de");
  assert.equal(de.locale, "de-Latn-DE");
  assert.equal(de.hourCycle, "h23");
  assert.equal(regional("en-US").hourCycle, "h12");
});

test("regional reads the first day of the week from getWeekInfo or the older weekInfo", () => {
  withLocale(
    function (tag) {
      return {
        maximize: () => tag,
        getWeekInfo: () => ({ firstDay: 1 }),
        weekInfo: { firstDay: 7 },
      };
    },
    () => {
      assert.equal(regional("de").firstDay, 1);
    },
  );
  withLocale(
    function (tag) {
      return {
        maximize: () => tag,
        weekInfo: { firstDay: 7 },
      };
    },
    () => {
      assert.equal(regional("en-US").firstDay, 7);
    },
  );
});

test("regional returns only the given tag when the browser rejects it", () => {
  assert.deepEqual(regional("not_a_tag"), { locale: "not_a_tag" });
});
