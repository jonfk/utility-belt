// The review page's Close · Bookmark · Group switch on a pending card: which
// action the person picked, with each mode's values remembered while they
// switch back and forth. No DOM.
import { jsonEqual } from "./batches";
import type { Action, Color } from "./types";

export type Mode = "close" | "bookmark" | "group";
export const MODES: readonly Mode[] = ["close", "bookmark", "group"];

export interface Choice {
  /** What the agent proposed; the switch can always return to it. */
  readonly proposed: Action;
  mode: Mode;
  /** Bookmark mode. */
  folder: string;
  close: boolean;
  /** Group mode, when it means a new group. */
  groupTitle: string;
  groupColor: Color | undefined;
}

/** The mode an action is shown in, or null for actions the switch does not offer. */
export function modeOf(action: Action): Mode | null {
  return action.type === "close" || action.type === "bookmark" || action.type === "group" ? action.type : null;
}

/** A fresh choice for a proposal, or null when the action gets no switch. */
export function initialChoice(proposed: Action): Choice | null {
  const mode = modeOf(proposed);
  if (!mode) return null;
  return {
    proposed,
    mode,
    folder: proposed.type === "bookmark" ? proposed.folder : "",
    // A bookmark proposal keeps its own; switching to Bookmark from elsewhere starts ticked.
    close: proposed.type === "bookmark" ? !!proposed.close : true,
    groupTitle: proposed.type === "group" && "title" in proposed ? proposed.title : "",
    groupColor: proposed.type === "group" && "title" in proposed ? proposed.color : undefined,
  };
}

/** The existing group a group proposal targets, which is what Group mode then means. */
export function proposedGroupId(choice: Choice): number | null {
  const p = choice.proposed;
  return p.type === "group" && "groupId" in p ? p.groupId : null;
}

/**
 * The action the choice stands for. When it means the same as the proposal,
 * the proposal itself is returned, so accepting unchanged sends no edit.
 */
export function choiceAction(choice: Choice): Action {
  const p = choice.proposed;
  switch (choice.mode) {
    case "close":
      return p.type === "close" ? p : { type: "close" };
    case "bookmark": {
      if (p.type === "bookmark" && p.folder === choice.folder && !!p.close === choice.close) return p;
      return { type: "bookmark", folder: choice.folder, close: choice.close };
    }
    case "group": {
      const groupId = proposedGroupId(choice);
      if (groupId !== null) return p;
      const a: Action = { type: "group", title: choice.groupTitle };
      if (choice.groupColor) a.color = choice.groupColor;
      if (p.type === "group" && "title" in p && p.windowId !== undefined) a.windowId = p.windowId;
      return jsonEqual(a, p) ? p : a;
    }
  }
}

/** Why the choice cannot be accepted yet, and which field to fix; null when it can. */
export function choiceProblem(choice: Choice): { field: "folder" | "group-title"; message: string } | null {
  if (choice.mode === "bookmark" && choice.folder.split("/").every((s) => s.trim() === "")) {
    return { field: "folder", message: "Choose a bookmark folder first." };
  }
  if (choice.mode === "group" && proposedGroupId(choice) === null && choice.groupTitle.trim() === "") {
    return { field: "group-title", message: "Name the new group first." };
  }
  return null;
}
