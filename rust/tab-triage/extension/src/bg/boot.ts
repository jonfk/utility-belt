// Per-browser-run id, shared by the ledger, restart detection and the
// snapshot's `browserRun`.

/**
 * chrome.storage.session is cleared when the browser restarts (and when the
 * extension is reloaded or updated); `fresh` is true in the first worker of
 * such a run.
 */
export interface Boot {
  id: string;
  fresh: boolean;
}

let bootPromise: Promise<Boot> | null = null;

export function boot(): Promise<Boot> {
  bootPromise ??= (async () => {
    try {
      const got = await chrome.storage.session.get("bootId");
      if (typeof got.bootId === "string") return { id: got.bootId, fresh: false };
      const id = crypto.randomUUID();
      await chrome.storage.session.set({ bootId: id });
      return { id, fresh: true };
    } catch {
      // storage.session unavailable: an id for this worker only.
      return { id: crypto.randomUUID(), fresh: false };
    }
  })();
  return bootPromise;
}

export const bootId = async (): Promise<string> => (await boot()).id;
