// A file that is no image reaches `onPaste` with its name, type and bytes,
// as a document copied in Files does: an item that offers its data under
// the document's type (no file URL) and suggests its name. The path is from
// the repository's root, where `nsh test` runs:
// `nsh test crates/nsh-platform-ios/tests/paste/Files.test.tsx --target ios`
import { open, test } from "nsh/test";

test("a pasted document reaches onPaste with its name and type", async () => {
  const app = await open("./App.tsx");
  await app.paste("id:field", { files: ["crates/nsh-platform-ios/tests/paste/report.pdf"] });
  await app.waitFor("text:pasted:report.pdf application/pdf 77");
});

// A document larger than the input's `pasteMaxSize` is not copied out of
// the pasteboard: `onPaste` names it in `tooLarge`, with its type and size.
test("a pasted document over pasteMaxSize reaches onPaste unread", async () => {
  const app = await open("./App.tsx");
  await app.paste("id:limited", { files: ["crates/nsh-platform-ios/tests/paste/report.pdf"] });
  await app.waitFor("text:limited:read no files unread report.pdf application/pdf 77");
});

// An image over the limit is typed from its first bytes, as a screenshot
// is named when it is read.
test("a pasted image over pasteMaxSize reaches onPaste unread", async () => {
  const app = await open("./App.tsx");
  await app.paste("id:limited", { files: ["examples/gallery/logo@2x.png"] });
  await app.waitFor("text:limited:read no files unread image.png image/png 8608");
});

// A text file copied in Files is a file too, though its type is text: it
// reaches `onPaste` with its name, type and bytes, and its content is not
// inserted as text. Text pasted beside it is.
test("a pasted text file reaches onPaste as a file, not as text", async () => {
  const app = await open("./App.tsx");
  await app.paste("id:field", { files: ["crates/nsh-platform-ios/tests/paste/notes.csv"] });
  await app.waitFor("text:pasted:notes.csv text/csv 19");
  await app.paste("id:inserting", {
    text: "see the table",
    files: ["crates/nsh-platform-ios/tests/paste/notes.csv"],
  });
  await app.waitFor("text:inserting:notes.csv text/csv 19 value:see the table");
});

// Images pasted together reach `onPaste` as their bytes were copied, one
// file an image: a GIF stays a GIF, and an image that does not decode
// (here text named `.png`) still arrives, for the app to say it cannot
// open it. Reading them through `UIImage` dropped the second and turned
// the first into a PNG.
test("pasted images reach onPaste as copied, an undecodable one too", async () => {
  const app = await open("./App.tsx");
  await app.paste("id:field", {
    files: ["crates/nsh-platform-ios/tests/paste/broken.png", "examples/gallery/bounce.gif"],
  });
  await app.waitFor("text:pasted:image.png image/png 25, image.gif image/gif 7709");
});

// An image copied in Files with a document keeps the name its item
// provider suggests.
test("a pasted image keeps the name its item suggests", async () => {
  const app = await open("./App.tsx");
  await app.paste("id:field", {
    files: [
      "crates/nsh-platform-ios/tests/paste/broken.png",
      "crates/nsh-platform-ios/tests/paste/report.pdf",
    ],
  });
  await app.waitFor("text:pasted:broken.png image/png 25, report.pdf application/pdf 77");
});
