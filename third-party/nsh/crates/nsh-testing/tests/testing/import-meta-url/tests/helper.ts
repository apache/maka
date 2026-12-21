import { fileURLToPath } from "url";

export const helperUrl = import.meta.url;
export const helperSiblingUrl = new URL("./sibling.txt", import.meta.url).href;
export const helperPath = fileURLToPath(import.meta.url);
