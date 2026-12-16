// Pending `wait` calls, resolved from the mutation path or a timer.
import { currentOf, getSessions, loadSession, serialize } from "./store";
import type { Session } from "../lib/types";

export type WaitReason = "done" | "all_resolved" | "timeout";
export interface WaitResult {
  reason: WaitReason;
  session: Session;
}

interface Waiter {
  resolve: (r: WaitResult | null) => void;
  timer: ReturnType<typeof setTimeout>;
}

const waiters = new Set<Waiter>();

/** setTimeout fires at once for a delay above this (2^31 - 1 ms, about 24.8 days). */
const MAX_TIMER_MS = 2_147_483_647;

export function readyReason(session: Session): WaitReason | null {
  if (session.done) return "done";
  if (session.counts.pending === 0) return "all_resolved";
  return null;
}

async function currentSession(): Promise<Session | null> {
  const sessions = await getSessions();
  const cur = currentOf(sessions);
  return cur ? loadSession(cur, cur.id) : null;
}

export function addWaiter(timeoutMs: number): Promise<WaitResult | null> {
  return new Promise((resolve) => {
    const waiter: Waiter = {
      resolve,
      timer: setTimeout(
        () => {
          waiters.delete(waiter);
          void serialize(currentSession).then((s) => resolve(s ? { reason: "timeout", session: s } : null));
        },
        Math.min(timeoutMs, MAX_TIMER_MS),
      ),
    };
    waiters.add(waiter);
  });
}

let checking = false;
let again = false;

/** Called after every mutation: resolves waiters whose condition now holds. */
export async function checkWaiters(): Promise<void> {
  if (waiters.size === 0) return;
  if (checking) {
    again = true;
    return;
  }
  checking = true;
  try {
    do {
      again = false;
      const session = await currentSession();
      const reason = session ? readyReason(session) : null;
      if (!session || !reason) continue;
      // oxlint-disable-next-line unicorn/no-useless-spread -- iterate a copy: entries are removed inside the loop
      for (const w of [...waiters]) {
        clearTimeout(w.timer);
        waiters.delete(w);
        w.resolve({ reason, session });
      }
    } while (again && waiters.size > 0);
  } finally {
    checking = false;
  }
}
