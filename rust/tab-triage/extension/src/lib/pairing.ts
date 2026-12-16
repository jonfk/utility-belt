// pairing.json: written by `tab-triage setup` into the installed extension.

export interface Pairing {
  port: number;
  /** 64 hex chars: the 32 secret bytes. */
  secret: string;
}

export type PairingResult = { ok: true; pairing: Pairing } | { ok: false; reason: string };

/** Validates the parsed contents of pairing.json. */
export function parsePairing(raw: unknown): PairingResult {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
    return { ok: false, reason: "pairing.json is not a JSON object" };
  }
  const r = raw as Record<string, unknown>;
  const port = r.port;
  if (typeof port !== "number" || !Number.isInteger(port) || port < 1 || port > 65535) {
    return { ok: false, reason: "pairing.json: port must be an integer from 1 to 65535" };
  }
  const secret = r.secret;
  if (typeof secret !== "string" || !/^[0-9a-fA-F]{64}$/.test(secret)) {
    return { ok: false, reason: "pairing.json: secret must be 64 hex characters" };
  }
  return { ok: true, pairing: { port, secret: secret.toLowerCase() } };
}
