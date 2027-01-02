// Checks file paths on Windows and Linux: `node scripts/test-paths.mjs`.
import assert from "node:assert/strict";

const { absolute, relativeTo, splitFile } = await import("../src/paths.ts");

assert.equal(absolute("C:\\proj\\", "src/a.c"), "C:\\proj\\src\\a.c");
assert.equal(absolute("C:\\proj", ""), "C:\\proj");
assert.equal(absolute("\\\\server\\share", "a.c"), "\\\\server\\share\\a.c");
assert.equal(absolute("/home/me/proj", "src/a.c"), "/home/me/proj/src/a.c");
assert.equal(absolute("/", "a.c"), "/a.c");
assert.equal(absolute("/", ""), "/");

assert.equal(relativeTo("C:\\Users\\me\\proj", "c:/Users/me/proj/src/main.rs"), "src/main.rs", "Windows ignores case");
assert.equal(relativeTo("C:\\Users\\me\\proj", "C:\\Users\\me\\proj\\"), "");
assert.equal(relativeTo("C:\\Users\\me\\proj", "c:/Users/me/proj2/x.rs"), null, "a sibling folder is outside");
assert.equal(relativeTo("C:\\Users\\me\\proj", "C:/Users/other/x.rs"), null);
assert.equal(relativeTo("/home/me/proj", "/home/me/proj/src/a.c"), "src/a.c");
assert.equal(relativeTo("/home/me/proj", "/home/me/Proj/a.c"), null, "Linux does not");
assert.equal(relativeTo("/", "/etc/hosts"), "etc/hosts");

assert.deepEqual(splitFile("C:\\proj\\a.c"), { root: "C:\\proj", path: "a.c" });
assert.deepEqual(splitFile("/home/me/a.c"), { root: "/home/me", path: "a.c" });
assert.deepEqual(splitFile("/a.c"), { root: "/", path: "a.c" });
assert.deepEqual(splitFile("C:\\a.c"), { root: "C:\\", path: "a.c" });
console.log("paths: ok");
