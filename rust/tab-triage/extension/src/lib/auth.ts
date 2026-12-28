// The daemon handshake (docs/protocol.md, "Handshake"): hex helpers and the
// HMAC-SHA-256 proofs both sides compute from the pairing secret.

const DAEMON_LABEL = "tab-triage/daemon/v1";
const EXTENSION_LABEL = "tab-triage/extension/v1";

/** Nonces are 16 random bytes, written as 32 lowercase hex chars. */
export const NONCE_BYTES = 16;

export function bytesToHex(bytes: Uint8Array): string {
  let out = "";
  for (const b of bytes) out += b.toString(16).padStart(2, "0");
  return out;
}

/** Decodes even-length hex (either case); null when it is not hex. */
export function hexToBytes(hex: string): Uint8Array<ArrayBuffer> | null {
  if (hex.length % 2 !== 0 || !/^[0-9a-fA-F]*$/.test(hex)) return null;
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  return out;
}

export function isNonce(value: unknown): value is string {
  return typeof value === "string" && value.length === NONCE_BYTES * 2 && /^[0-9a-f]+$/.test(value);
}

export function randomNonce(): string {
  return bytesToHex(crypto.getRandomValues(new Uint8Array(NONCE_BYTES)));
}

/** Imports the pairing secret (hex) as an HMAC-SHA-256 key. */
export async function importSecret(secretHex: string): Promise<CryptoKey> {
  const raw = hexToBytes(secretHex);
  if (!raw) throw new Error("the pairing secret is not hex");
  return crypto.subtle.importKey("raw", raw, { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
}

async function hmacHex(key: CryptoKey, label: string, clientNonce: string, serverNonce: string): Promise<string> {
  const message = new TextEncoder().encode(`${label}:${clientNonce}:${serverNonce}`);
  return bytesToHex(new Uint8Array(await crypto.subtle.sign("HMAC", key, message)));
}

/** What the daemon sends in `auth.challenge`. */
export function daemonProof(key: CryptoKey, clientNonce: string, serverNonce: string): Promise<string> {
  return hmacHex(key, DAEMON_LABEL, clientNonce, serverNonce);
}

/** What the extension sends in `auth.proof`. */
export function extensionProof(key: CryptoKey, clientNonce: string, serverNonce: string): Promise<string> {
  return hmacHex(key, EXTENSION_LABEL, clientNonce, serverNonce);
}

/** String comparison whose time does not depend on where equal-length strings differ. */
export function constantTimeEqual(a: string, b: string): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return diff === 0;
}
