import type { Thread } from "./api";

export interface ThreadNode {
  thread: Thread;
  children: ThreadNode[];
}

export function buildThreadTree(threads: readonly Thread[]): ThreadNode[] {
  const nodes = new Map<string, ThreadNode>();
  for (const thread of threads) {
    if (thread.status !== "archived") nodes.set(thread.thread_id, { thread, children: [] });
  }

  const parents = new Map<ThreadNode, ThreadNode>();
  for (const node of nodes.values()) {
    const id = node.thread.parent_thread_id;
    const parent = id && nodes.get(id);
    if (parent && parent.thread.project_id === node.thread.project_id) parents.set(node, parent);
  }

  // 循環の参加者だけをルートに戻し、そこへつながる通常の子は残す。
  const checked = new Set<ThreadNode>();
  for (const start of nodes.values()) {
    const path = new Set<ThreadNode>();
    let current: ThreadNode | undefined = start;
    while (current && !checked.has(current)) {
      if (path.has(current)) {
        const chain = [...path];
        for (const member of chain.slice(chain.indexOf(current))) parents.delete(member);
        break;
      }
      path.add(current);
      current = parents.get(current);
    }
    for (const node of path) checked.add(node);
  }

  const roots: ThreadNode[] = [];
  for (const node of nodes.values()) {
    const parent = parents.get(node);
    if (parent) parent.children.push(node);
    else roots.push(node);
  }
  return roots;
}

function* descendants(node: ThreadNode) {
  const pending = [...node.children];
  while (pending.length) {
    const child = pending.pop()!;
    yield child.thread;
    for (const next of child.children) pending.push(next);
  }
}

export function summarizeDescendants(node: ThreadNode) {
  let total = 0;
  let active = 0;
  let openApprovals = 0;
  for (const thread of descendants(node)) {
    total++;
    if (thread.activity !== "idle") active++;
    openApprovals += thread.open_approvals;
  }
  return { total, active, openApprovals };
}

export function hasSelected(node: ThreadNode, selectedId: string | null): boolean {
  if (selectedId === null) return false;
  for (const thread of descendants(node)) {
    if (thread.thread_id === selectedId) return true;
  }
  return false;
}
