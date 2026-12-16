// Keyed in-place reordering of a list of children. No DOM: the caller supplies
// the two operations, so the review page can use it on elements and tests on
// plain arrays.

export interface ChildOps<N> {
  /** Inserts `node` before `ref` (at the end when `ref` is null), moving it if it is already a child. */
  insertBefore(node: N, ref: N | null): void;
  remove(node: N): void;
}

/**
 * Makes a parent whose children are `current` have exactly the children
 * `desired`, in that order, touching as few nodes as possible: nodes not
 * desired are removed, new nodes are inserted, and of the nodes in both lists
 * the largest set that is already in the right relative order stays where it
 * is (never removed or re-inserted). The rest are moved.
 *
 * `keep`, when it is in both lists, is guaranteed to be one of the nodes that
 * stay: moving a DOM node takes focus out of anything inside it.
 */
export function reconcile<N>(
  current: readonly N[],
  desired: readonly N[],
  ops: ChildOps<N>,
  keep: N | null = null,
): void {
  const want = new Set(desired);
  for (const node of current) if (!want.has(node)) ops.remove(node);
  const stay = stayingNodes(current, desired, keep);
  let ref: N | null = null;
  for (let i = desired.length - 1; i >= 0; i--) {
    const node = desired[i]!;
    if (!stay.has(node)) ops.insertBefore(node, ref);
    ref = node;
  }
}

/**
 * The nodes of `desired` that are also in `current` and form a longest
 * subsequence already in the same relative order there, including `keep`
 * whenever it is in both lists.
 */
export function stayingNodes<N>(current: readonly N[], desired: readonly N[], keep: N | null = null): Set<N> {
  const at = new Map<N, number>();
  current.forEach((n, i) => at.set(n, i));
  // Positions in `current` of the desired nodes that already exist, in desired order.
  let seq = desired.filter((n) => at.has(n)).map((n) => ({ node: n, pos: at.get(n)! }));
  const keepPos = keep !== null && desired.includes(keep) ? at.get(keep) : undefined;
  if (keepPos !== undefined) {
    // Only nodes that can stay together with `keep`: before it in both lists, or after it in both.
    const keepIdx = seq.findIndex((e) => e.node === keep);
    seq = seq.filter((e, i) => e.node !== keep && (i < keepIdx ? e.pos < keepPos : e.pos > keepPos));
  }
  const stay = new Set(longestIncreasing(seq).map((e) => e.node));
  if (keepPos !== undefined) stay.add(keep!);
  return stay;
}

/** A longest subsequence with strictly increasing `pos` (patience sorting, O(n log n)). */
function longestIncreasing<T extends { pos: number }>(seq: readonly T[]): T[] {
  const tails: number[] = []; // index into seq of the smallest tail of each length
  const prev: number[] = Array.from({ length: seq.length }, () => -1);
  for (let i = 0; i < seq.length; i++) {
    const pos = seq[i]!.pos;
    let lo = 0;
    let hi = tails.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (seq[tails[mid]!]!.pos < pos) lo = mid + 1;
      else hi = mid;
    }
    if (lo > 0) prev[i] = tails[lo - 1]!;
    tails[lo] = i;
  }
  const out: T[] = [];
  for (let i = tails.length > 0 ? tails[tails.length - 1]! : -1; i !== -1; i = prev[i]!) out.push(seq[i]!);
  return out.reverse();
}
