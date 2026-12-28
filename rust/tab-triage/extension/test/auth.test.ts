import { describe, expect, test } from "vite-plus/test";
import {
  bytesToHex,
  constantTimeEqual,
  daemonProof,
  extensionProof,
  hexToBytes,
  importSecret,
  isNonce,
  randomNonce,
} from "../src/lib/auth";

// The test vector from docs/protocol.md, "Handshake".
const SECRET = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
const CLIENT_NONCE = "00112233445566778899aabbccddeeff";
const SERVER_NONCE = "ffeeddccbbaa99887766554433221100";
const DAEMON_PROOF = "06c9fbadb1b44f89b60190981c340cb65724a8662114f8f778288b9114129783";
const EXTENSION_PROOF = "09a38fc6cee5d56c6fe1037bddfd45a92b04cc306553671fbf6ac21ebf7b6700";

describe("handshake proofs", () => {
  test("match the protocol's test vector", async () => {
    const key = await importSecret(SECRET);
    expect(await daemonProof(key, CLIENT_NONCE, SERVER_NONCE)).toBe(DAEMON_PROOF);
    expect(await extensionProof(key, CLIENT_NONCE, SERVER_NONCE)).toBe(EXTENSION_PROOF);
  });
  test("depend on the secret and on the nonce order", async () => {
    const other = await importSecret("ff".repeat(32));
    expect(await daemonProof(other, CLIENT_NONCE, SERVER_NONCE)).not.toBe(DAEMON_PROOF);
    const key = await importSecret(SECRET);
    expect(await daemonProof(key, SERVER_NONCE, CLIENT_NONCE)).not.toBe(DAEMON_PROOF);
  });
  test("a secret that is not hex is refused", async () => {
    await expect(importSecret("zz".repeat(32))).rejects.toThrow();
  });
});

describe("hex", () => {
  test("round-trips and writes lowercase", () => {
    const bytes = hexToBytes("00ff10Ab");
    expect(bytes).toEqual(new Uint8Array([0, 255, 16, 171]));
    expect(bytesToHex(bytes!)).toBe("00ff10ab");
    expect(bytesToHex(new Uint8Array())).toBe("");
  });
  test("odd length or non-hex is null", () => {
    expect(hexToBytes("abc")).toBeNull();
    expect(hexToBytes("zz")).toBeNull();
    expect(hexToBytes("0x00")).toBeNull();
  });
});

test("nonces are 32 lowercase hex chars and random", () => {
  const a = randomNonce();
  expect(isNonce(a)).toBe(true);
  expect(a).not.toBe(randomNonce());
  expect(isNonce(CLIENT_NONCE)).toBe(true);
  expect(isNonce(CLIENT_NONCE.toUpperCase())).toBe(false);
  expect(isNonce(CLIENT_NONCE.slice(1))).toBe(false);
  expect(isNonce(42)).toBe(false);
});

test("constantTimeEqual", () => {
  expect(constantTimeEqual(DAEMON_PROOF, DAEMON_PROOF)).toBe(true);
  expect(constantTimeEqual(DAEMON_PROOF, EXTENSION_PROOF)).toBe(false);
  expect(constantTimeEqual(DAEMON_PROOF, DAEMON_PROOF.slice(0, -1))).toBe(false);
  expect(constantTimeEqual("", "")).toBe(true);
});
