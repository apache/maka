import { expect, open, test } from "nsh/test";

test("the environment is what open asks for", async () => {
  const app = await open("./App.tsx", {
    colorScheme: "dark",
    locale: "de_DE",
    localeSettings: {
      timeZone: "Europe/Berlin",
      languages: ["de-AT", "de_DE", "en"],
      hourCycle: "h12",
      temperatureUnit: "fahrenheit",
    },
    reducedMotion: true,
    fontScale: 1.3,
    platform: "android",
    width: 320,
    height: 640,
  });
  expect(app.shows("Scheme: dark")).toBe(true);
  expect(app.shows("Locale: de-DE")).toBe(true);
  expect(app.shows("Zone: Europe/Berlin")).toBe(true);
  expect(app.shows("Intl agrees: true")).toBe(true);
  expect(app.shows("Languages: de-AT,de-DE,en")).toBe(true);
  // What open does not set is the locale's region's.
  expect(app.shows("Regional: h12 1 metric fahrenheit")).toBe(true);
  expect(app.shows("Motion: reduced")).toBe(true);
  expect(app.shows("Font scale: 1.3")).toBe(true);
  expect(app.shows("OS: android")).toBe(true);
  expect(app.shows("Size: 320x640")).toBe(true);
});

test("the defaults are a light iPhone in en-US", async () => {
  const app = await open("./App.tsx");
  expect(app.shows("Scheme: light")).toBe(true);
  expect(app.shows("Locale: en-US")).toBe(true);
  expect(app.shows("Motion: full")).toBe(true);
  expect(app.shows("Font scale: 1")).toBe(true);
  expect(app.shows("OS: ios")).toBe(true);
  expect(app.shows("Size: 390x844")).toBe(true);
  expect(app.shows("Reserved: none")).toBe(true);
  expect(app.shows("App: active")).toBe(true);
  expect(app.shows("Zone: UTC")).toBe(true);
  expect(app.shows("Intl agrees: true")).toBe(true);
  expect(app.shows("Languages: en-US")).toBe(true);
  expect(app.shows("Regional: h12 7 us fahrenheit")).toBe(true);
});

test("the reserved regions are what open asks for", async () => {
  // A partly folded display laid out in landscape: its fold down the middle.
  const app = await open("./App.tsx", {
    width: 951,
    height: 669,
    reservedRegions: [{ kind: "division", bounds: { origin: { x: 460, y: 0 }, size: { width: 31, height: 669 } } }],
  });
  expect(app.shows("Reserved: division 460,0 31x669")).toBe(true);
});

test("the reserved regions change while the app runs", async () => {
  const app = await open("./App.tsx", { width: 951, height: 669 });
  expect(app.shows("Reserved: none")).toBe(true);
  // The display folds: its fold appears, then moves, then goes.
  await app.setReservedRegions([{ kind: "division", bounds: { origin: { x: 460, y: 0 }, size: { width: 31, height: 669 } } }]);
  expect(app.shows("Reserved: division 460,0 31x669")).toBe(true);
  await app.setReservedRegions([
    { kind: "division", bounds: { origin: { x: 0, y: 330 }, size: { width: 951, height: 9 } } },
    { kind: "occlusion", bounds: { origin: { x: 400, y: 0 }, size: { width: 150, height: 30 } } },
  ]);
  expect(app.shows("Reserved: division 0,330 951x9; occlusion 400,0 150x30")).toBe(true);
  await app.setReservedRegions([]);
  expect(app.shows("Reserved: none")).toBe(true);
});

test("the software keyboard is what open asks for, and what the test raises", async () => {
  const app = await open("./App.tsx", { keyboardHeight: 336 });
  expect(app.shows("Keyboard: 336")).toBe(true);
  // A style that reads `env(keyboard-inset-height)` follows it: the composer
  // at the page's bottom is a keyboard's height taller with the keyboard up.
  const raised = app.layout("id:composer")!.height;
  // Put away, then up again: what a field taking the focus and leaving it
  // looks like on a phone.
  await app.setKeyboardHeight(0);
  expect(app.shows("Keyboard: 0")).toBe(true);
  const put = app.layout("id:composer")!.height;
  expect(raised - put).toBe(336);
  await app.setKeyboardHeight(250);
  expect(app.shows("Keyboard: 250")).toBe(true);
  expect(app.layout("id:composer")!.height - put).toBe(250);
});

test("the regional preferences follow the system's", async () => {
  const app = await open("./App.tsx", { locale: "en_GB", localeSettings: { firstDayOfWeek: 7 } });
  expect(app.shows("Regional: h23 7 uk celsius")).toBe(true);
  await app.setLocaleSettings({ hourCycle: "h12", measurementSystem: "metric" });
  expect(app.shows("Regional: h12 7 metric celsius")).toBe(true);
  // What it does not name stays.
  expect(app.shows("Languages: en-GB")).toBe(true);
  expect(app.shows("Zone: UTC")).toBe(true);
  await expect(() => app.setLocaleSettings({ firstDayOfWeek: 8 })).rejects.toThrow(
    "8 is not a day of the week",
  );
  await expect(() => open("./App.tsx", { localeSettings: { firstDayOfWeek: 0 } })).rejects.toThrow(
    "0 is not a day of the week",
  );
});

test("the languages are the locale's unless open lists others", async () => {
  const app = await open("./App.tsx", { locale: "fr_FR" });
  expect(app.shows("Languages: fr-FR")).toBe(true);
});

test("the languages follow the system's", async () => {
  const app = await open("./App.tsx");
  await app.setLocaleSettings({ languages: ["ja-JP", "en-US"] });
  expect(app.shows("Languages: ja-JP,en-US")).toBe(true);
  await expect(() => app.setLocaleSettings({ languages: ["!"] })).rejects.toThrow("names no language");
  await expect(() => open("./App.tsx", { localeSettings: { languages: [] } })).rejects.toThrow(
    "names no language",
  );
});

test("the appearance and the viewport change while the app runs", async () => {
  const app = await open("./App.tsx");
  await app.setColorScheme("dark");
  expect(app.shows("Scheme: dark")).toBe(true);
  await app.setViewport(844, 390);
  expect(app.shows("Size: 844x390")).toBe(true);
});

test("the lifecycle follows the system's", async () => {
  const app = await open("./App.tsx");
  await app.setLifecycle("inactive");
  expect(app.shows("App: inactive")).toBe(true);
  await app.setLifecycle("background");
  expect(app.shows("App: background")).toBe(true);
  await app.setLifecycle("active");
  expect(app.shows("App: active")).toBe(true);
});

test("the system waking from sleep counts", async () => {
  const app = await open("./App.tsx");
  expect(app.shows("Wakes: 0")).toBe(true);
  await app.wake();
  expect(app.shows("Wakes: 1")).toBe(true);
  await app.wake();
  expect(app.shows("Wakes: 2")).toBe(true);
  expect(app.shows("App: active")).toBe(true);
});

test("the network follows the system's route", async () => {
  const app = await open("./App.tsx");
  // Until the platform says, the kind is unknown, which counts as online.
  expect(app.shows("Network: online unknown false false unknown")).toBe(true);
  await app.setNetworkState({ kind: "none" });
  expect(app.shows("Network: offline none false false unknown")).toBe(true);
  await app.setNetworkState({ kind: "cellular", expensive: true, constrained: true });
  expect(app.shows("Network: online cellular true true unknown")).toBe(true);
  // What it does not name stays.
  await app.setNetworkState({ cellularData: "restricted" });
  expect(app.shows("Network: online cellular true true restricted")).toBe(true);
  await app.setNetworkState({ kind: "wifi", expensive: false, constrained: false, cellularData: "notRestricted" });
  expect(app.shows("Network: online wifi false false notRestricted")).toBe(true);
});

test("the time zone follows the system's", async () => {
  const app = await open("./App.tsx");
  await app.setLocaleSettings({ timeZone: "Asia/Tokyo" });
  expect(app.shows("Zone: Asia/Tokyo")).toBe(true);
  expect(app.shows("Intl agrees: true")).toBe(true);
  await expect(() => app.setLocaleSettings({ timeZone: "Not a zone" })).rejects.toThrow(
    "is not a time zone",
  );
  expect(app.shows("Zone: Asia/Tokyo")).toBe(true);
});

test("an invalid time zone fails open", async () => {
  await expect(() => open("./App.tsx", { localeSettings: { timeZone: "../zone" } })).rejects.toThrow(
    "is not a time zone",
  );
});

test("a font scale that is not a positive number fails open", async () => {
  await expect(() => open("./App.tsx", { fontScale: 0 })).rejects.toThrow("fontScale must be a positive number");
});

test("an invalid locale fails open", async () => {
  await expect(() => open("./App.tsx", { locale: "!" })).rejects.toThrow("is not a locale");
});

test("a route's function answers from the request", async () => {
  const app = await open("./App.tsx", {
    network: {
      "POST https://api.test/echo": (request) => ({
        status: 201,
        body: `${request.method} ${request.headers["x-item"]} ${request.body}`,
      }),
      "POST https://api.test/items/*": async (request) => ({ body: request.url.split("/").pop() }),
    },
  });
  await app.press("Echo");
  await app.waitFor("Result: 201 POST 7 hello");
  await app.press("Item");
  await app.waitFor("Result: 200 7");
  const requests = app.requests();
  expect(requests).toHaveLength(2);
  expect(requests[0].url).toBe("https://api.test/echo");
  expect(requests[0].method).toBe("POST");
  expect(requests[0].body).toBe("hello");
  expect(requests[1].url).toBe("https://api.test/items/7");
});

test("a route fails or answers late as it says", async () => {
  const app = await open("./App.tsx", {
    network: {
      "POST https://api.test/down": { error: "offline" },
      "POST https://api.test/slow": { body: "at last", delay: 300 },
    },
  });
  await app.press("Down");
  await app.waitFor("Result: failed: Network request failed: offline");
  await app.press("Slow");
  expect(app.shows("Result: 200 at last")).toBe(false);
  await app.waitFor("Result: 200 at last");
});

test("a route's function that throws fails the step", async () => {
  const app = await open("./App.tsx", {
    network: {
      "POST https://api.test/broken": () => {
        throw new Error("no such item");
      },
    },
  });
  await expect(() => app.press("Broken")).rejects.toThrow("no such item");
});

test("a route's function may hold its answer over steps", async () => {
  const answers: ((body: string) => void)[] = [];
  const held = () => new Promise<{ body: string }>((resolve) => answers.push((body) => resolve({ body })));
  const app = await open("./App.tsx", {
    network: { "POST https://api.test/items/7": held, "POST https://api.test/echo": () => ({ body: "echoed" }) },
  });
  await app.press("Item");
  expect(app.shows("Result: none")).toBe(true);
  // Steps go on, waits keep their own time and other routes answer.
  await expect(() => app.waitFor("Result: 200 seven", { timeout: 100 })).rejects.toMatchObject({
    code: "ETIMEDOUT",
  });
  await app.press("Echo");
  await app.waitFor("Result: 200 echoed");
  answers[0]("seven");
  await app.waitFor("Result: 200 seven");
});

test("a held answer reaches a step taken along with another", async () => {
  let answer = () => {};
  const app = await open("./App.tsx", {
    network: {
      "POST https://api.test/items/7": () => new Promise((resolve) => (answer = () => resolve({ body: "seven" }))),
    },
  });
  await app.press("Item");
  setTimeout(answer, 500);
  // The short one ends before the answer comes: the other still hears of it.
  await Promise.all([app.wait(50), app.waitFor("Result: 200 seven")]);
});

test("a route's function that throws after a while fails the step", async () => {
  const app = await open("./App.tsx", {
    network: {
      "POST https://api.test/broken": async () => {
        await new Promise((resolve) => setTimeout(resolve, 300));
        throw new Error("no such item");
      },
    },
  });
  await expect(() => app.press("Broken")).rejects.toThrow("no such item");
});
