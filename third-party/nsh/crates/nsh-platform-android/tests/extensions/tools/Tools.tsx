import picture from "./picture.png";

export default function activate(api: { add(tool: { label: string; picture: unknown }): void }) {
  api.add({ label: "A tool from an extension", picture });
}
