import crypto from "node:crypto";
import http from "node:http";
import { once } from "node:events";

// src-tauri/tauri.e2e.conf.json has this address and the public part of this key.
const PORT = 21417;
const ADDRESS = `http://127.0.0.1:${PORT}`;
const sha256 = (text) => crypto.createHash("sha256").update(text).digest();
const KEY_ID = sha256("Zinnia E2E update key id").subarray(0, 8);
const PRIVATE_KEY = crypto.createPrivateKey({
  key: Buffer.concat([
    // An Ed25519 key in PKCS #8 is these bytes and then the key itself.
    Buffer.from("302e020100300506032b657004220420", "hex"),
    sha256("Zinnia E2E update key"),
  ]),
  format: "der",
  type: "pkcs8",
});

const OS = { darwin: "darwin", linux: "linux", win32: "windows" };
const PROCESSOR = { arm64: "aarch64", x64: "x86_64" };
const os = OS[process.platform];
const processor = PROCESSOR[process.arch];
/** The feeds of a release that a build without an installer asks for. */
const FEEDS = [
  `${os}-${processor}`,
  `${os}-beta-${processor}${os === "darwin" ? "-app" : ""}`,
];

const base64 = (...parts) =>
  Buffer.concat(parts.map((part) => Buffer.from(part))).toString("base64");

/** The public key as the configuration of the app has it. */
export function updatePublicKey() {
  const key = crypto
    .createPublicKey(PRIVATE_KEY)
    .export({ format: "der", type: "spki" })
    .subarray(-32);
  return base64(
    `untrusted comment: Zinnia E2E updates\n${base64("Ed", KEY_ID, key)}\n`,
  );
}

/** Signs a file in the format of a release (minisign). */
export function signUpdate(bytes) {
  const digest = crypto.createHash("blake2b512").update(bytes).digest();
  const signature = crypto.sign(null, digest, PRIVATE_KEY);
  const comment = "timestamp:0\tfile:zinnia";
  const both = crypto.sign(
    null,
    Buffer.concat([signature, Buffer.from(comment)]),
    PRIVATE_KEY,
  );
  return base64(
    [
      "untrusted comment: signature of a Zinnia E2E update",
      base64("ED", KEY_ID, signature),
      `trusted comment: ${comment}`,
      `${base64(both)}\n`,
    ].join("\n"),
  );
}

/** Offers updates under the addresses that a release has. */
export async function startUpdateServer() {
  const answers = new Map();
  const requests = [];
  const server = http.createServer((request, response) => {
    const answer = answers.get(request.url);
    requests.push(`${request.url} ${answer ? 200 : 404}`);
    response.writeHead(answer ? 200 : 404).end(answer);
  });
  server.listen(PORT, "127.0.0.1");
  await once(server, "listening");
  return {
    requests,
    offer(version, file, signature) {
      answers.clear();
      answers.set("/download", file);
      const update = { url: `${ADDRESS}/download`, signature };
      for (const name of FEEDS) {
        const feed = {
          version,
          pub_date: new Date().toISOString(),
          platforms: { [name]: update },
        };
        answers.set(`/latest/latest-${name}.json`, JSON.stringify(feed));
      }
    },
    close() {
      server.closeAllConnections();
      server.close();
    },
  };
}
