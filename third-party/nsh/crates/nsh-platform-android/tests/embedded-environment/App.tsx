import { host, mount, platform, View } from "nsh";

// What an app reads once as it starts, handed to the regression.
const { os, version, idiom } = platform;
host.post("platform", { os, version, idiom });

mount(() => <View />);
