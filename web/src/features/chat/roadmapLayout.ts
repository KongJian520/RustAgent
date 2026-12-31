import type { ConversationTreeNodeSummary } from "../../api/types";

export const ROADMAP_NODE_WIDTH = 224;
export const ROADMAP_NODE_HEIGHT = 86;
export const ROADMAP_H_GAP = 28;
export const ROADMAP_V_GAP = 48;
export const ROADMAP_PADDING = 40;

export interface PositionedRoadmapNode {
  node: ConversationTreeNodeSummary;
  depth: number;
  x: number;
  y: number;
  isLeaf: boolean;
  isActiveLeaf: boolean;
}

export interface RoadmapEdge {
  id: string;
  fromTurnId: string;
  toTurnId: string;
  path: string;
  isActive: boolean;
}

export interface RoadmapLayout {
  nodes: PositionedRoadmapNode[];
  edges: RoadmapEdge[];
  width: number;
  height: number;
  leafCount: number;
}

const ROOT_KEY = "__root__";

/**
 * Computes a deterministic top-down tree layout for a session's conversation
 * roadmap, centering every parent over its children subtrees.
 */
export function computeRoadmapLayout(
  nodes: readonly ConversationTreeNodeSummary[],
): RoadmapLayout {
  if (nodes.length === 0) {
    return {
      nodes: [],
      edges: [],
      width: ROADMAP_PADDING * 2,
      height: ROADMAP_PADDING * 2,
      leafCount: 0,
    };
  }

  const byId = new Map<string, ConversationTreeNodeSummary>();
  for (const node of nodes) {
    byId.set(node.turn_id, node);
  }

  const childrenMap = new Map<string, ConversationTreeNodeSummary[]>();
  const roots: ConversationTreeNodeSummary[] = [];

  for (const node of nodes) {
    const parentKey =
      node.parent_id && byId.has(node.parent_id) ? node.parent_id : ROOT_KEY;
    if (parentKey === ROOT_KEY) {
      roots.push(node);
    } else {
      const list = childrenMap.get(parentKey);
      if (list) {
        list.push(node);
      } else {
        childrenMap.set(parentKey, [node]);
      }
    }
  }

  // Measure subtree pixel widths with cycle protection.
  const subtreeWidths = new Map<string, number>();
  const measuring = new Set<string>();

  const measureWidth = (turnId: string): number => {
    const cached = subtreeWidths.get(turnId);
    if (cached !== undefined) return cached;
    if (measuring.has(turnId)) return ROADMAP_NODE_WIDTH;
    measuring.add(turnId);

    const children = childrenMap.get(turnId) ?? [];
    let width = ROADMAP_NODE_WIDTH;
    if (children.length > 0) {
      const childrenTotal =
        children.reduce((acc, child) => acc + measureWidth(child.turn_id), 0) +
        ROADMAP_H_GAP * (children.length - 1);
      width = Math.max(ROADMAP_NODE_WIDTH, childrenTotal);
    }
    measuring.delete(turnId);
    subtreeWidths.set(turnId, width);
    return width;
  };

  for (const root of roots) {
    measureWidth(root.turn_id);
  }

  const positioned: PositionedRoadmapNode[] = [];
  const positionedById = new Map<string, PositionedRoadmapNode>();
  const visited = new Set<string>();
  let maxDepth = 0;

  const place = (
    node: ConversationTreeNodeSummary,
    leftX: number,
    depth: number,
  ) => {
    if (visited.has(node.turn_id)) return;
    visited.add(node.turn_id);
    if (depth > maxDepth) maxDepth = depth;

    const width = subtreeWidths.get(node.turn_id) ?? ROADMAP_NODE_WIDTH;
    const x = leftX + (width - ROADMAP_NODE_WIDTH) / 2;
    const y = ROADMAP_PADDING + depth * (ROADMAP_NODE_HEIGHT + ROADMAP_V_GAP);
    const children = childrenMap.get(node.turn_id) ?? [];
    const isLeaf = children.length === 0;
    const hasActiveChild = children.some((child) => child.is_active);
    const item: PositionedRoadmapNode = {
      node,
      depth,
      x,
      y,
      isLeaf,
      isActiveLeaf: node.is_active && !hasActiveChild,
    };
    positioned.push(item);
    positionedById.set(node.turn_id, item);

    if (children.length > 0) {
      const childrenTotal =
        children.reduce(
          (acc, child) =>
            acc + (subtreeWidths.get(child.turn_id) ?? ROADMAP_NODE_WIDTH),
          0,
        ) +
        ROADMAP_H_GAP * (children.length - 1);
      let cursorX = leftX + (width - childrenTotal) / 2;
      for (const child of children) {
        const childWidth =
          subtreeWidths.get(child.turn_id) ?? ROADMAP_NODE_WIDTH;
        place(child, cursorX, depth + 1);
        cursorX += childWidth + ROADMAP_H_GAP;
      }
    }
  };

  let rootCursorX = ROADMAP_PADDING;
  for (const root of roots) {
    const rootWidth = subtreeWidths.get(root.turn_id) ?? ROADMAP_NODE_WIDTH;
    place(root, rootCursorX, 0);
    rootCursorX += rootWidth + ROADMAP_H_GAP;
  }

  const edges: RoadmapEdge[] = [];
  for (const item of positioned) {
    const parentId = item.node.parent_id;
    if (!parentId) continue;
    const parent = positionedById.get(parentId);
    if (!parent) continue;

    const x1 = parent.x + ROADMAP_NODE_WIDTH / 2;
    const y1 = parent.y + ROADMAP_NODE_HEIGHT;
    const x2 = item.x + ROADMAP_NODE_WIDTH / 2;
    const y2 = item.y;
    const midY = (y1 + y2) / 2;
    edges.push({
      id: `${parentId}->${item.node.turn_id}`,
      fromTurnId: parentId,
      toTurnId: item.node.turn_id,
      path: `M ${x1} ${y1} C ${x1} ${midY}, ${x2} ${midY}, ${x2} ${y2}`,
      isActive: parent.node.is_active && item.node.is_active,
    });
  }

  const totalWidth = Math.max(
    ROADMAP_NODE_WIDTH + ROADMAP_PADDING * 2,
    rootCursorX - ROADMAP_H_GAP + ROADMAP_PADDING,
  );
  const totalHeight =
    ROADMAP_PADDING * 2 +
    (maxDepth + 1) * ROADMAP_NODE_HEIGHT +
    maxDepth * ROADMAP_V_GAP;
  const leafCount = positioned.filter((item) => item.isLeaf).length;

  return {
    nodes: positioned,
    edges,
    width: totalWidth,
    height: totalHeight,
    leafCount,
  };
}
