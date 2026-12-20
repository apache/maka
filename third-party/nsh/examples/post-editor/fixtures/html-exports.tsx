import { Storage } from "nsh";
import { RichEditorSession } from "nsh/base";
import "../App";

// The preview can't show a second export of identical HTML. Count calls
// in this test app only, keeping the real serializer and its output.
const getHTML = RichEditorSession.prototype.getHTML;
let calls = 0;
RichEditorSession.prototype.getHTML = function () {
  void Storage.setItem("htmlExports", String(++calls));
  return getHTML.call(this);
};
