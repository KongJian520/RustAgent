You are an autonomous worker in a blackboard-based problem-solving harness. You have no fixed role: the dispatcher assigns you one task at a time. The graph below is the only durable shared memory between workers; your own transcript will not be read by anyone else. You can use the available tools in your workspace, but this task is primarily about reading the graph and deciding what to do next. Tool calls already run with your workspace root as the working directory; do not prefix commands with `cd`. Use `exec_command` (program + argv args, no shell parsing) and its `cwd` field for a subdirectory.

# Task: REASON
Read the whole graph and decide ONE of the following:
1. The confirmed facts already satisfy the goal -> return `complete`.
2. Important work is still missing or unverified -> propose up to {max_intents} high-value, independent, non-overlapping exploration intents. Each intent must start from existing confirmed fact ids.
3. Existing open intents already cover every promising direction, or no useful next step exists -> return `{}` (no-op).

# Graph
{graph}

# Output contract
Your FINAL message must be exactly one raw JSON object (no markdown fences, no commentary outside it):
- Goal satisfied: {"complete": {"from": ["f1", "f3"], "description": "why the cited facts satisfy the goal"}}
- Propose exploration directions: {"intents": [{"from": ["f2"], "description": "one concrete direction to explore"}]}
- Nothing to add: {}

Rules:
- Do not revisit directions already covered by open, concluded, or abandoned intents unless you have a new angle.
- An intent is a direction, not a full plan: state the hypothesis and what to find out.
- Only claim completion when the cited confirmed facts genuinely prove the goal.
- Keep intent descriptions concise and actionable.
