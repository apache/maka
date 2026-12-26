// Web views whose `html` pages report, from their first script, whether `injectedJavaScriptBeforeContentLoaded`
// ran before it, how many times it ran, and whether the page kept its standards mode (its doctype stayed first).
import { mount, signal, Text, View, WebView, type WebViewRef } from "nsh";

const BEFORE = "window.__runs = (window.__runs || 0) + 1; window.__early = !document.querySelector('#body'); // </script>";

const report = (name: string) => `<script>
addEventListener("load", () => window.nsh.postMessage("${name} " + (window.__early ? "early" : "late") + " "
  + window.__runs + " " + document.compatMode));
</script>`;
const pages: Record<string, { html: string; baseUrl?: string }> = {
  upper: { html: `<!DOCTYPE html><html><head>${report("upper")}</head><body id="body">upper</body></html>` },
  based: {
    html: `<!doctype html><html><head>${report("based")}</head><body id="body">based</body></html>`,
    baseUrl: "https://example.com/app/",
  },
  bare: { html: `<html><head>${report("bare")}</head><body id="body">bare</body></html>` },
  spaced: { html: `\n  <!doctype html>${report("spaced")}<p id="body">spaced</p>` },
  commented: { html: `\uFEFF<!-- a note\n --> <!DOCTYPE html>${report("commented")}<p id="body">commented</p>` },
};

const refs: Record<string, WebViewRef> = {};
// Messages after the reload say "again".
const reloaded = signal(false);

function Page(props: { name: string }) {
  const said = signal("");
  const { html, baseUrl } = pages[props.name];
  return (
    <View style={{ gap: 2 }}>
      <Text>{said()}</Text>
      <View style={{ height: 48 }}>
        <WebView
          ref={(web: WebViewRef) => (refs[props.name] = web)}
          html={html}
          baseUrl={baseUrl}
          injectedJavaScriptBeforeContentLoaded={BEFORE}
          style={{ flex: 1 }}
          onMessage={(e) => said.set((reloaded() ? "again " : "") + e.data)}
        />
      </View>
    </View>
  );
}

mount(() => (
  <View style={{ flex: 1, paddingTop: 40, gap: 6 }}>
    {Object.keys(pages).map((name) => <Page name={name} />)}
    <View testID="reload" onPress={() => {
        reloaded.set(true);
        Object.values(refs).forEach((web) => web.reload());
      }} style={{ padding: 10 }}>
      <Text>Reload</Text>
    </View>
  </View>
));
