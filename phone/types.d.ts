// What the host sends a phone, for the type check. The fields of a row are the daemon's
// own (`web/snapshot.d.ts`); `session_list.rs` has a test that they keep their names.

import type { Agent } from '../web/repo';
import type { AgentQuestion, Asking, EndedPrView, Interaction, PrView, SessionView } from '../web/snapshot';

export type Row = Pick<SessionView, 'id' | 'workspace' | 'branch' | 'title' | 'name' | 'agent' | 'state' | 'killed'
  | 'asleep' | 'interaction' | 'asking' | 'wants' | 'queue' | 'refine' | 'review' | 'pass' | 'pr' | 'prs'
  | 'prs_unlinked' | 'inbox' | 'draft'>;
export type Past = Row & { created_ms: number, resumable: boolean };
export type Pr = Pick<PrView, 'number' | 'title' | 'url' | 'is_draft' | 'mergeable' | 'checks' | 'workspace' | 'session'>;
export type Question = AgentQuestion;
export type Ask = Interaction;
export type { Asking };

export type Project = {
  path: string, name: string, live: boolean,
  identicon: boolean, band: number | null, colour: string | null,
  main_held_by: string | null, several_in_main: boolean,
  agents: Agent[], default_agent: Agent, sessions: Row[], prs: Pr[], prs_ended?: EndedPrView[],
};
export type List = { rev: number, checkouts: Project[] };

/** `crates/orchd/src/thread.rs`. */
export type Block = { at: number, n: number, when: string | null } & (
  | { kind: 'you', text: string, from: string | null }
  | { kind: 'agent', text: string, replies: string[] }
  | { kind: 'tool', id: string, name: string, line: string }
  | { kind: 'note', text: string });
export type Page = {
  of: string, blocks: Block[], ended: { id: string, failed: boolean }[],
  start: number | null, end: number, more: boolean,
};
/** What a phone keeps of a conversation. `gap` is set when older words are not on the phone. */
export type Chat = { key: string, of: string, blocks: Block[], ended: Record<string, boolean>, start: number | null, end: number };
export type Opened = { input: unknown, output: string | null, failed: boolean };
export type Waiting = { id: string, text: string, from: string | null };
export type Draft = { text: string, from: string | null, rev: number };
export type Drafts = { draft: Draft, desk: { text: string, whole: boolean } | null };

/** A line written here, until the host's own page or queue has it. */
export type Line = {
  id: string, at: number, checkout: string, session: string, text: string,
  st: 'sending' | 'sent' | 'queued' | 'failed', why?: string,
  /** Where the conversation ended when it was sent, so an older line with these words is not it. */
  after: number, of: string | null,
};

export type Pairing = {
  relay: string, secret: string, token: string, machine: string, key: string, desktop: string, from: string,
};

declare global {
  const nacl: {
    randomBytes(n: number): Uint8Array<ArrayBuffer>,
    sign: { keyPair: { fromSeed(seed: Uint8Array): { publicKey: Uint8Array, secretKey: Uint8Array } },
      detached(message: Uint8Array, secret: Uint8Array): Uint8Array },
    box: { (data: Uint8Array, nonce: Uint8Array, to: Uint8Array, mine: Uint8Array): Uint8Array,
      open(sealed: Uint8Array, nonce: Uint8Array, from: Uint8Array, mine: Uint8Array): Uint8Array<ArrayBuffer> | null,
      keyPair: { (): { publicKey: Uint8Array, secretKey: Uint8Array },
        fromSecretKey(secret: Uint8Array): { publicKey: Uint8Array, secretKey: Uint8Array } } },
  };
  interface Window {
    jsQR?: (data: Uint8ClampedArray, width: number, height: number) => { data: string } | null;
    BarcodeDetector?: { new (options: { formats: string[] }): { detect(from: HTMLVideoElement): Promise<{ rawValue: string }[]> },
      getSupportedFormats(): Promise<string[]> };
  }
}
