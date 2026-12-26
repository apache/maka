"""The ways between the Effects wall and the effects' pages, on the built site in a browser.

    python website/tests/effects-browser.py [website/dist] [--browser chromium|webkit|firefox]

Requires Python Playwright and its browser. `--channel chrome` runs the
installed Chrome, which plays the loops: Playwright's Chromium has no H.264.

The catalog is a repository of its own: any sound one passes, whichever effects
it has and however few. What needs a second effect, or a loop, is left out
where there is none.
"""
import argparse
import functools
import html
import http.server
import pathlib
import re
import sys
import threading
import time

from playwright.sync_api import Error, TimeoutError, sync_playwright

# The pages the site's script fetches come when the test says so, or never.
HOLD = """if (self === top) {
  const real = self.fetch, held = {};
  self.asked = [];
  self.hold = (path) => (held[path] = Promise.withResolvers());
  self.fetch = async (address, options) => {
    const path = new URL(address?.url ?? address, location.href).pathname.replace(/\\/$/, '');
    self.asked.push(path);
    await held[path]?.promise;
    return real(address, options);
  };
}"""

# What the reader has before them; `faded` is what cannot be seen and should be.
STATE = """() => {
  const views = [...document.querySelectorAll('#main > .effects, #main > .effect')].filter((view) => !view.closest('.effects-rehearsal'));
  const parts = views.flatMap((view) => [view, ...view.children]).filter((part) => !part.hidden && !part.matches('style'));
  const stills = views.flatMap((view) => [...view.querySelectorAll('.effect-tile__picture')]);
  return {
    path: location.pathname.replace(/\\/$/, ''),
    title: document.title,
    lang: document.documentElement.lang,
    name: views.map((view) => view.querySelector('h1')?.textContent).join(),
    wall: views.map((view) => view.matches('.effects')).join(),
    faded: parts.filter((part) => getComputedStyle(part).opacity !== '1').length + stills.filter((still) => still.style.visibility).length,
    moved: views.filter((view) => view.style.position || view.style.zIndex).length,
  };
}"""

LOOP = """(id) => {
  const video = document.querySelector(`#main > .effects .effect-tile[data-effect="${id}"] video`);
  // The rehearsal takes it along for a moment.
  return video?.dataset.playing !== undefined && !video.paused && video.currentTime;
}"""


class Site(http.server.SimpleHTTPRequestHandler):
    # What was asked for of the player, by a worker or a frame as well, and how long it takes to come.
    player, late = [], 0
    # Pages that are not there.
    missing = set()
    # Pages come at once, as from `astro preview`; GitHub Pages leads to their address with a slash first.
    direct = False

    def do_GET(self):
        if Site.direct and not self.path.endswith("/") and pathlib.Path(self.translate_path(self.path)).is_dir():
            self.path += "/"
        if self.path.rstrip("/") in Site.missing:
            return self.send_error(404)
        if ".wasm" in self.path:
            Site.player.append(self.path)
            time.sleep(Site.late)
        super().do_GET()

    def send_error(self, code, *rest):
        # As GitHub Pages does.
        if code != 404:
            return super().send_error(code, *rest)
        page = (pathlib.Path(self.directory) / "404.html").read_bytes()
        self.send_response(404)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(page)))
        self.end_headers()
        self.wfile.write(page)

    def log_message(self, *_):
        pass

    def handle(self):
        # A page that is left drops what it was loading.
        try:
            super().handle()
        except OSError:
            pass


class Server(http.server.ThreadingHTTPServer):
    # A page asks for more at once than the 5 that wait by default. The rest is cut off on macOS, and a page that did not
    # come is loaded by the browser instead: not what is tested here.
    request_queue_size = 128


class Checks:
    def __init__(self, browser, dist, url):
        self.browser, self.dist, self.url, self.failed = browser, dist, url, 0
        tiles = re.findall(r'data-effect="([a-z0-9-]+)"(.*?)</a>', self.html("/effects"), re.S)
        self.ids = [id for id, _ in tiles]
        # A tile without a loop keeps its still.
        self.loops = [id for id, tile in tiles if "<video" in tile]

    def html(self, path):
        return (self.dist / path.strip("/") / "index.html").read_text()

    def open(self, path, **options):
        self.page = self.browser.new_context(**{"viewport": {"width": 1280, "height": 800}, **options}).new_page()
        self.page.add_init_script(HOLD)
        self.page.goto(self.url + path, wait_until="load")
        return self.page

    def close(self):
        self.page.context.close()

    def say(self, name, wrong):
        self.failed += bool(wrong)
        print("FAIL" if wrong else "ok  ", name, wrong or "", flush=True)

    def press(self, where):
        self.page.locator(where).first.evaluate("(link) => link.click()")

    def travel(self, by):
        # Not from within the call: the page may be loaded again.
        self.page.evaluate("(by) => void setTimeout(() => history.go(by))", by)

    def arrive(self, by):
        """Travels within the page, until the page knows: on a slow machine that takes longer than any fixed wait."""
        self.page.evaluate("() => { self.told = false; addEventListener('popstate', () => (self.told = true), { once: true }); }")
        self.travel(by)
        self.page.wait_for_function("self.told")

    def release(self, path, comes=True):
        self.page.evaluate("([path, comes]) => comes ? held(path).resolve() : held(path).reject(new TypeError('Failed to fetch'))", [path, comes])

    def hold(self, path):
        self.page.evaluate("(path) => { const one = hold(path); const all = (self.all ??= {}); all[path] = one; self.held = (path) => all[path]; }", path)

    def stands(self, name, path):
        """Address, title, view and what is seen of it are all those of `path`."""
        self.page.wait_for_timeout(1200)
        page = self.html(path)
        text = lambda tag: html.unescape(re.search(rf"<{tag}[^>]*>([^<]*)</{tag}>", page)[1])
        wall = path.endswith("/effects")
        want = {"path": path, "title": text("title"), "name": text("h1"), "wall": str(wall).lower(), "faded": 0, "moved": 0}
        for _ in range(20):
            # A slow machine is still on its way.
            try:
                state = self.page.evaluate(STATE)
            except Error as error:
                if "context was destroyed" not in str(error):
                    raise
                state = {}  # It is being loaded.
            wrong = {key: (state.get(key), value) for key, value in want.items() if state.get(key) != value}
            if not wrong:
                break
            self.page.wait_for_timeout(300)
        self.say(name, wrong)

    def becomes(self, there, arg=None):
        """Waits for `there`, which a slow machine gets to later, also in a page that is still being loaded."""
        try:
            self.page.wait_for_function(there, arg=arg, timeout=15000)
        except TimeoutError:
            pass

    def on_its_way(self):
        """A press, Back or Forward while a page is on its way: the last one counts."""
        one = self.ids[0]
        here = f"/effects/{one}"
        to_wall, following = ".effect__bar a:not([rel])", ".effect__bar a[rel=next]"

        def waiting():
            # A browser that has not seen the wall, and does not get it yet.
            page = self.open(here, extra_http_headers={"Save-Data": "on"})
            page.context.add_init_script("Object.defineProperty(navigator, 'connection', { value: { saveData: true } });")
            page.reload(wait_until="load")
            self.hold("/effects")
            page.evaluate("scrollTo(0, 100)")
            self.press(to_wall)
            page.wait_for_timeout(400)
            return page

        waiting()
        self.travel(-1)
        self.stands("Back while the wall is on its way", here)
        self.release("/effects")
        self.stands("  and the wall comes after all", here)
        self.travel(1)
        self.stands("  Forward to it", "/effects")
        self.close()

        page = waiting()
        self.press(to_wall)
        seen = page.evaluate("""async () => {
          const about = document.querySelector('#main > .effect > header');
          let most = 0;
          held('/effects').resolve();
          for (const end = performance.now() + 1000; performance.now() < end && about.isConnected; await new Promise(requestAnimationFrame)) most = Math.max(most, +getComputedStyle(about).opacity);
          return most;
        }""")
        self.say("the wall comes: what had faded does not come up again", seen > 0.05 and seen)
        self.stands("the wall asked for twice", "/effects")
        self.travel(-1)
        self.stands("  one Back leaves it", here)
        self.close()

        waiting()
        # What fails before the page knows of Back is still wanted, and is left to the browser.
        self.arrive(-1)
        self.release("/effects", comes=False)
        self.stands("the wall fails after the reader has gone back", here)
        self.close()

        if len(self.ids) < 2:
            return print("skip the ways between two effects: there is one")
        two = self.ids[1]
        other = f"/effects/{two}"

        page = waiting()
        self.press(following)
        self.release("/effects")
        path = page.evaluate("location.pathname").rstrip("/")
        self.stands("another effect while the wall is on its way", path)
        self.travel(-1)
        self.stands("  Back to the wall", "/effects")
        self.say("  at its top, not where the effect was scrolled to", page.evaluate("scrollY"))
        self.close()

        page = self.open("/effects")
        self.hold(here), self.hold(other)
        # Not the first: the wall's rehearsal may have its page already.
        self.press(f'.effect-tile[data-effect="{two}"]')
        page.wait_for_timeout(100)
        self.travel(-1)
        self.stands("Back while an effect is on its way", "/effects")
        self.arrive(1)
        page.wait_for_timeout(600)
        self.arrive(-1)
        self.press(f'#main > .effects .effect-tile[data-effect="{one}"]')
        page.wait_for_timeout(100)
        self.release(other, comes=False)
        self.release(here)
        self.stands("an effect fails after the reader has gone elsewhere", here)
        self.close()

        page = self.open("/effects")
        self.press(f'.effect-tile[data-effect="{one}"]')
        page.wait_for_timeout(1200)
        following_path = page.locator(following).first.evaluate("(link) => new URL(link.href).pathname").rstrip("/")
        page.evaluate("fetch = ((real) => async (address, options) => real(address, options))(fetch)")
        self.press(following)
        page.wait_for_timeout(60)
        self.travel(-2)
        self.stands("twice Back while the next effect opens", "/effects")
        self.travel(2)
        self.stands("twice Forward", following_path)
        self.travel(-1)
        page.wait_for_timeout(60)
        self.travel(1)
        self.stands("Back and Forward at once", following_path)
        self.close()

    def languages(self):
        """The wall in the other language than the bar is loaded as a page of its own."""
        page = self.open("/zh-CN/effects")
        self.press(".effect-tile")
        page.wait_for_timeout(1200)
        page.reload(wait_until="load")
        self.travel(-1)
        self.stands("the Chinese wall from an effect that was loaded again", "/zh-CN/effects")
        self.say("  its bar is Chinese too", page.evaluate("document.documentElement.lang") != "zh-CN" and "it is not")
        self.close()

        Site.direct = True
        page = self.open("/zh-CN/effects")
        page.evaluate("scrollTo(0, 1239)")
        page.wait_for_timeout(200)
        left = page.evaluate("scrollY")
        self.press(".effect-tile")
        page.wait_for_timeout(1200)
        page.reload(wait_until="load")
        page.evaluate("scrollTo(0, 150)")
        page.wait_for_timeout(200)
        self.travel(-1)
        self.stands("the Chinese wall that was scrolled", "/zh-CN/effects")
        # The page shows before its script puts it there.
        self.becomes("(left) => Math.abs(scrollY - left) <= 1", left)
        at = page.evaluate("scrollY")
        self.say("  at the place it was left", abs(at - left) > 1 and {"at": at, "left at": left})
        Site.direct = False
        self.close()

    def missing(self):
        """An effect's page that is not there: the site's own page says so, and Back leads to the wall."""
        Site.missing.add(f"/effects/{self.ids[0]}")
        page = self.open("/effects")
        self.press(".effect-tile")
        page.wait_for_timeout(1500)
        self.say("an effect that is not there", page.locator(".effects, .effect").count() and "its page shows")
        self.travel(-1)
        self.stands("  Back to the wall", "/effects")
        Site.missing.clear()
        self.close()

    def bar(self):
        """What moves does not lie in the way of the bar, seen or not."""
        if len(self.ids) < 2:
            return print("skip Next while an effect opens: there is one effect")
        page = self.open("/effects", viewport={"width": 390, "height": 844})
        self.press(".effect-tile")
        self.stands("an effect opens on a phone", f"/effects/{self.ids[0]}")
        self.travel(-1)
        self.stands("  Back to the wall", "/effects")
        # All in one step: a slow machine is through with the way by the next frame.
        covered = page.evaluate("""(id) => {
          document.querySelector(`#main > .effects .effect-tile[data-effect="${id}"]`).click();
          const moving = document.getAnimations().filter((animation) => animation.effect.target?.closest?.('#main > .effect'));
          const link = document.querySelector('#main > .effect .effect__bar a[rel=next]');
          const { x, y, width, height } = link.getBoundingClientRect();
          return [30, 100, 200, 300].filter((at) => {
            for (const animation of moving) (animation.pause(), (animation.currentTime = at));
            return !link.contains(document.elementFromPoint(x + width / 2, y + height / 2));
          });
        }""", self.ids[0])
        self.say("Next can be pressed while the effect opens", covered and {"covered at (ms)": covered})
        self.close()

    def loads(self):
        """While the player is on its way the loop plays on in the stage, and a line says so after a second."""
        needs = "#main > .effect .effect__needs:not([hidden])"
        phone = {"viewport": {"width": 390, "height": 844}, "has_touch": True, "is_mobile": True}
        for late in (True, False):
            page = self.open("/effects", **phone)
            Site.late = 4 if late else 0
            tall = page.evaluate("""() => [...document.querySelectorAll('#main > .effects .effect-tile')].find((tile) => {
              const { width, height } = tile.querySelector('.effect-tile__picture').getBoundingClientRect();
              return height > width * 1.12 && tile.querySelector('video');
            })?.dataset.effect""")
            plays = page.evaluate("document.createElement('video').canPlayType('video/mp4; codecs=\"avc1.640028\"')") and tall
            id = tall or self.ids[0]
            tile = page.locator(f'#main > .effects .effect-tile[data-effect="{id}"]')
            tile.evaluate("(tile) => tile.scrollIntoView({ block: 'center' })")
            if plays:
                page.wait_for_function(f"(id) => ({LOOP})(id) > 0", arg=id, timeout=15000)
            page.evaluate("""() => {
              self.seen = { lines: [], loop: [] };
              const look = () => {
                const line = document.querySelector('#main > .effect .effect__loading')?.textContent ?? '';
                if (line !== (seen.lines.at(-1) ?? '')) seen.lines.push(line);
                const video = document.querySelector('#main > .effect .effect__clip video');
                if (video && !video.paused) seen.loop.push(video.currentTime);
                requestAnimationFrame(look);
              };
              look();
            }""")
            tile.evaluate("(tile) => tile.click()")
            page.wait_for_selector(f"#main > .effect .effect__still[data-drawn], {needs}", state="attached", timeout=60000)
            if page.locator(needs).count():
                print(f"skip the wait for {id}: this browser cannot run it")
                Site.late = 0
                self.close()
                continue
            page.wait_for_timeout(500)
            seen = page.evaluate("({ lines: seen.lines, span: Math.max(...seen.loop) - Math.min(...seen.loop), over: document.querySelectorAll('#main > .effect .effect__clip video').length })")
            if late:
                self.say("a slow player: one line, gone with the first frame", seen["lines"] != ["Loading the effect…", ""] and seen["lines"])
                if plays:
                    self.say("  the loop plays on until then, and is gone", ((seen["span"] or 0) < 0.5 or seen["over"]) and seen)
            self.travel(-1)
            page.wait_for_timeout(1500)
            Site.late = 0
            if plays:
                self.say("  and it is back in its tile", page.evaluate("(id) => !document.querySelector(`#main > .effects .effect-tile[data-effect=\"${id}\"] video`)", id))
            self.close()

    def touch(self):
        """By touch: the loops play on after the way back, and the player waits for the first touch."""
        phone = {"viewport": {"width": 390, "height": 844}, "has_touch": True, "is_mobile": True}
        touch = "(link) => link.dispatchEvent(new Event('touchstart', { bubbles: true }))"
        page = self.open("/effects", **phone)
        page.evaluate("Object.defineProperty(navigator, 'connection', { value: { saveData: true } })")
        page.context.add_init_script("Object.defineProperty(navigator, 'connection', { value: { saveData: true } })")
        page.reload(wait_until="load")
        Site.player.clear()
        page.locator(".effect-tile").first.evaluate(touch)
        page.wait_for_timeout(1500)
        self.say("a touch loads no player for one who saves data", list(Site.player))
        self.close()

        Site.player.clear()
        page = self.open("/effects", **phone)
        page.wait_for_timeout(6000)
        self.say("the wall alone loads no player", list(Site.player))
        self.becomes("!document.querySelector('.effects-rehearsal')")
        self.say("  nor does the rehearsal leave anything", page.locator(".effects-rehearsal").count())
        page.locator("#main > .effects h1").evaluate(touch)
        page.wait_for_timeout(1500)
        self.say("the first touch on it does, once", len(Site.player) != 1 and list(Site.player))
        plays = page.evaluate("document.createElement('video').canPlayType('video/mp4; codecs=\"avc1.640028\"')")
        if not plays:
            print("skip the loops: this browser does not play them")
            return self.close()

        # WebKit's build for Linux says that a loop put back into the page plays, and its clock stands at 0: the tile then
        # shows the first frame, which is its still. On macOS the clock goes on.
        stands_still = sys.platform == "linux" and self.browser.browser_type.name == "webkit"

        def loop(name, id, back=False):
            page.locator(f'#main > .effects .effect-tile[data-effect="{id}"]').evaluate("(tile) => tile.scrollIntoView({ block: 'center' })")
            try:
                if back and stands_still:
                    page.wait_for_function(f"(id) => ({LOOP})(id) !== false", arg=id, timeout=8000)
                    return self.say(name, "")
                page.wait_for_function(LOOP, arg=id, timeout=8000)
                first = page.evaluate(LOOP, id)
                page.wait_for_function(f"([id, first]) => {{ const at = ({LOOP})(id); return at !== false && at !== first; }}", arg=[id, first], timeout=3000)
                self.say(name, "")
            except Exception:
                self.say(name, page.evaluate("(id) => { const video = document.querySelector(`#main > .effects .effect-tile[data-effect=\"${id}\"] video`); return { y: scrollY, rehearsing: document.querySelectorAll('.effects-rehearsal').length, paused: video?.paused, at: video?.currentTime, ...video?.dataset }; }", id))

        if not self.loops:
            print("skip the loops: no tile has one")
            return self.close()
        for id in self.loops:
            loop(f"{id}: its loop plays", id)
            self.press(f'#main > .effects .effect-tile[data-effect="{id}"]')
            page.wait_for_timeout(1200)
            self.travel(-1)
            page.wait_for_timeout(1000)
            loop("  and after the way back", id, back=True)
        self.travel(1)
        page.wait_for_timeout(1200)
        self.travel(-1)
        page.wait_for_timeout(1000)
        loop("  after Forward and Back", id, back=True)
        self.travel(1)
        page.wait_for_timeout(1200)
        page.reload(wait_until="load")
        self.travel(-1)
        page.wait_for_timeout(1500)
        loop("  after a reload of the effect and Back", id)
        self.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("dist", nargs="?", default=pathlib.Path(__file__).parent.parent / "dist", type=pathlib.Path)
    parser.add_argument("--browser", default="chromium", choices=["chromium", "webkit", "firefox"])
    parser.add_argument("--channel")
    parser.add_argument("--executable")
    options = parser.parse_args()
    if not (options.dist / "effects/index.html").exists():
        return print("The site was built without the Effects pages.")
    server = Server(("127.0.0.1", 0), functools.partial(Site, directory=options.dist))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with sync_playwright() as playwright:
        browser = getattr(playwright, options.browser).launch(channel=options.channel, executable_path=options.executable)
        checks = Checks(browser, options.dist, f"http://127.0.0.1:{server.server_port}")
        if not checks.ids:
            return print("The wall has no effects.")
        checks.on_its_way()
        checks.languages()
        checks.missing()
        checks.bar()
        if options.browser != "firefox":
            checks.loads()
            checks.touch()
        browser.close()
    sys.exit(1 if checks.failed else 0)


if __name__ == "__main__":
    main()
