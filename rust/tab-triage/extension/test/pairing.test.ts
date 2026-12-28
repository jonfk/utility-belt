import { expect, test } from "vite-plus/test";
import { parsePairing } from "../src/lib/pairing";

const SECRET = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

test("a valid pairing file", () => {
  expect(parsePairing({ port: 47821, secret: SECRET })).toEqual({ ok: true, pairing: { port: 47821, secret: SECRET } });
  expect(parsePairing({ port: 1, secret: SECRET.toUpperCase() })).toEqual({
    ok: true,
    pairing: { port: 1, secret: SECRET },
  });
  expect(parsePairing({ port: 65535, secret: SECRET, extra: true }).ok).toBe(true);
});

test("port must be an integer from 1 to 65535", () => {
  for (const port of [0, 65536, -1, 47821.5, "47821", null, undefined]) {
    expect(parsePairing({ port, secret: SECRET }).ok).toBe(false);
  }
});

test("secret must be 64 hex chars", () => {
  for (const secret of [SECRET.slice(2), `${SECRET}00`, `${SECRET.slice(2)}zz`, "", 7, null]) {
    expect(parsePairing({ port: 47821, secret }).ok).toBe(false);
  }
});

test("not an object", () => {
  for (const raw of [null, [], "x", 3]) {
    const res = parsePairing(raw);
    expect(res.ok).toBe(false);
    if (!res.ok) expect(res.reason).toMatch(/pairing\.json/);
  }
});
