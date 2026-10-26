// SP2: execute the locked package's parser and authentication helpers, never its CLI.
// Only the GoogleGenAI constructor is replaced at the SDK boundary: no HTTP or paid call.
// A private VM has no host environment, filesystem imports, credentials, or network.
import { readFileSync } from "node:fs";
import vm from "node:vm";

const input = JSON.parse(readFileSync(0, "utf8"));
const context = vm.createContext({ process: { env: {}, versions: {} }, URL });
const modules = new Map();
const source = name => readFileSync(new URL(name, import.meta.url), "utf8");
const dependencies = {
  "@google/genai": {
    GoogleGenAI: class { constructor(options) { Object.assign(this, options); } },
    ResourceScope: { COLLECTION: "COLLECTION" },
  },
  "../utils/headers.js": { providerHeadersToRecord: headers => headers },
  "../utils/pi-user-agent.js": { getPiUserAgent: () => "sp2-offline" },
  "chalk": { default: {} },
  "../config.js": {
    APP_NAME: "pi", CONFIG_DIR_NAME: ".pi", ENV_AGENT_DIR: "PI_CODING_AGENT_DIR",
    ENV_SESSION_DIR: "PI_CODING_AGENT_SESSION_DIR",
  },
};

async function load(name, exports = "") {
  if (modules.has(name)) return modules.get(name);
  const text = source(name);
  const module = new vm.SourceTextModule(text + exports, { context, identifier: name });
  modules.set(name, module);
  await module.link(async specifier => {
    if (specifier.endsWith("/provider-env.js")) return load("provider-env.js");
    // Every unexercised dependency throws if a tested path starts depending on it.
    // Named exports are taken from the unmodified package's import declaration.
    const declaration = [...text.matchAll(/import\s+([\s\S]*?)\s+from\s+["']([^"']+)["']/g)]
      .find(match => match[2] === specifier)?.[1];
    if (!declaration) throw new Error(`Unresolved SP2 dependency: ${specifier}`);
    const names = declaration.startsWith("{")
      ? declaration.replace(/[{}]/g, "").split(",").map(x => x.trim()).filter(Boolean)
      : ["default"];
    const values = dependencies[specifier] ?? {};
    return new vm.SyntheticModule(names, function () {
      for (const name of names) {
        this.setExport(name, values[name] ?? (() => {
          throw new Error(`Unexpected SP2 dependency call: ${specifier}:${name}`);
        }));
      }
    }, { context });
  });
  await module.evaluate();
  return module;
}

const parser = (await load("args.js")).namespace;
const keys = (await load("env-api-keys.js")).namespace;
// Instrumentation exposes private helpers; it does not replace their implementation.
const vertex = (await load("google-vertex.js", `\nexport {
  resolveApiKey, resolveProject, resolveLocation, createClient, createClientWithApiKey
};`)).namespace;
const parsed = parser.parseArgs(input.argv);
if (parsed.diagnostics.length) throw new Error("Locked pi rejected launch argv");
const models = JSON.parse(source("google-vertex.json"));
const model = models[parsed.provider]?.[`chat:${parsed.model}`];
if (!model) throw new Error("Selected provider/model is absent from locked pi");
const options = {
  env: input.env,
  apiKey: keys.getEnvApiKey(parsed.provider, input.env) ?? "<authenticated>",
};
const apiKey = vertex.resolveApiKey(options);
const client = apiKey
  ? vertex.createClientWithApiKey(model, apiKey)
  : vertex.createClient(model, vertex.resolveProject(options), vertex.resolveLocation(options),
      undefined, options.env);
process.stdout.write(JSON.stringify({ parsed, client }));
