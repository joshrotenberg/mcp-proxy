// A script for the JS runtime, used by the opt-in JS test in
// tests/wasm_backend.rs.
const notes = { a: "first", b: "second" };
mcp.tool("shout", {
  description: "Upper-case some text",
  inputSchema: { type: "object", properties: { text: { type: "string" } }, required: ["text"] },
}, ({ text }) => text.toUpperCase() + "!");
mcp.template("kv://{key}", { name: "value", mimeType: "text/plain" }, (uri, { key }) => {
  if (!(key in notes)) throw mcp.notFound(`no key ${key}`);
  return notes[key];
});
mcp.template("tree://{+path}", { name: "path" }, (uri, { path }) => path);
