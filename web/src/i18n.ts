export type Locale = "zh" | "en";

const STORAGE_KEY = "harness-locale";

export function loadLocale(): Locale {
  try {
    const saved = localStorage.getItem(STORAGE_KEY);
    if (saved === "zh" || saved === "en") return saved;
  } catch {
    // Ignore storage errors.
  }
  return "zh";
}

export function saveLocale(locale: Locale) {
  try {
    localStorage.setItem(STORAGE_KEY, locale);
  } catch {
    // Ignore storage errors.
  }
}

export interface Messages {
  appName: string;
  workspace: string;
  dark: string;
  light: string;
  newSession: string;
  cancel: string;
  create: string;
  creating: string;
  sessionIdPlaceholder: string;
  optionalTitlePlaceholder: string;
  noProviders: string;
  noEnabledModels: string;
  sessionsHeading: string;
  loadingSessions: string;
  noSessions: string;
  settings: string;
  deleteSessionLabel: (id: string) => string;
  stop: string;
  stopping: string;
  send: string;
  sending: string;
  messagePlaceholder: string;
  selectSessionPlaceholder: string;
  emptyTitle: string;
  emptySubtitle: string;
  loadingConversation: string;
  startConversation: string;
  reasoning: string;
  streamingLabel: string;
  close: string;
  providersTab: string;
  credentialsTab: string;
  configuredProviders: string;
  noProvidersConfigured: string;
  addProvider: string;
  editProvider: (id: string) => string;
  cancelEdit: string;
  providerId: string;
  displayName: string;
  protocol: string;
  baseUrl: string;
  credentialId: string;
  credentialIdHint: string;
  apiKeyLabel: string;
  apiKeyPlaceholder: string;
  models: string;
  autoDiscover: string;
  discovering: string;
  addModel: string;
  modelIdPlaceholder: string;
  modelNamePlaceholder: string;
  enabled: string;
  defaultModelOptional: string;
  defaultModelPlaceholder: string;
  createProvider: string;
  saveChanges: string;
  saving: string;
  edit: string;
  delete: string;
  referencedByProviders: string;
  check: string;
  configured: string;
  notConfigured: string;
  saveSecret: string;
  remove: string;
  discoveredCount: (count: number) => string;
  noModelsReturned: string;
  needBaseUrl: string;
  needOneModel: string;
  apiKeyInCredIdHint: string;
  providerCreated: (id: string) => string;
  providerUpdated: (id: string) => string;
  providerDeleted: (id: string) => string;
  credentialSaved: (id: string) => string;
  credentialRemoved: (id: string) => string;
  protocolResponses: string;
  protocolChatShelved: string;
  protocolAnthropicShelved: string;
  protocolGeminiShelved: string;
  statusIdle: string;
  statusRunning: string;
  statusCompleted: string;
  statusCancelled: string;
  statusFailed: string;
}

const zh: Messages = {
  appName: "ai-harness",
  workspace: "工作台",
  dark: "深色",
  light: "浅色",
  newSession: "+ 新建会话",
  cancel: "取消",
  create: "创建",
  creating: "创建中...",
  sessionIdPlaceholder: "会话 ID（如 demo-1）",
  optionalTitlePlaceholder: "标题（可选）",
  noProviders: "暂无提供商",
  noEnabledModels: "暂无可用模型",
  sessionsHeading: "会话列表",
  loadingSessions: "正在加载会话...",
  noSessions: "暂无会话",
  settings: "设置",
  deleteSessionLabel: (id) => `删除会话 ${id}`,
  stop: "停止",
  stopping: "停止中...",
  send: "发送",
  sending: "发送中...",
  messagePlaceholder: "输入消息，Enter 发送，Shift+Enter 换行...",
  selectSessionPlaceholder: "请先选择或创建会话...",
  emptyTitle: "ai-harness-rs",
  emptySubtitle: "从左侧新建或选择一个会话开始对话。",
  loadingConversation: "正在加载对话...",
  startConversation: "发送一条消息开始此会话。",
  reasoning: "思考过程",
  streamingLabel: "助手 · 生成中",
  close: "关闭",
  providersTab: "提供商",
  credentialsTab: "凭据",
  configuredProviders: "已配置的提供商",
  noProvidersConfigured: "暂未配置提供商，请在下方添加（当前仅开放 openai_responses）。",
  addProvider: "添加提供商",
  editProvider: (id) => `编辑提供商：${id}`,
  cancelEdit: "取消编辑",
  providerId: "提供商 ID",
  displayName: "显示名称",
  protocol: "协议",
  baseUrl: "Base URL",
  credentialId: "凭据 ID",
  credentialIdHint: "仅填引用名（如 openai-key），勿填明文密钥",
  apiKeyLabel: "API Key（可选，保存时自动写入凭据）",
  apiKeyPlaceholder: "sk-...（仅写入，不回显）",
  models: "模型列表",
  autoDiscover: "自动探测",
  discovering: "探测中...",
  addModel: "+ 添加模型",
  modelIdPlaceholder: "模型 ID（如 gpt-4.1）",
  modelNamePlaceholder: "显示名称",
  enabled: "启用",
  defaultModelOptional: "默认模型 ID（可选）",
  defaultModelPlaceholder: "默认取第一个模型",
  createProvider: "创建提供商",
  saveChanges: "保存修改",
  saving: "保存中...",
  edit: "编辑",
  delete: "删除",
  referencedByProviders: "提供商引用的凭据",
  check: "检查",
  configured: "已配置",
  notConfigured: "未配置",
  saveSecret: "保存密钥",
  remove: "移除",
  discoveredCount: (count) => `已探测到 ${count} 个模型。`,
  noModelsReturned: "上游接口未返回任何模型。",
  needBaseUrl: "请先填写 Base URL 再执行自动探测。",
  needOneModel: "请至少添加一个模型。",
  apiKeyInCredIdHint: "你似乎把 API Key 填进了「凭据 ID」，请把密钥填到「API Key」输入框。",
  providerCreated: (id) => `已创建提供商「${id}」。`,
  providerUpdated: (id) => `已更新提供商「${id}」。`,
  providerDeleted: (id) => `已删除提供商「${id}」。`,
  credentialSaved: (id) => `已保存凭据「${id}」。`,
  credentialRemoved: (id) => `已移除凭据「${id}」。`,
  protocolResponses: "OpenAI Responses（可用）",
  protocolChatShelved: "OpenAI Chat（暂搁置）",
  protocolAnthropicShelved: "Anthropic Messages（暂搁置）",
  protocolGeminiShelved: "Gemini GenerateContent（暂搁置）",
  statusIdle: "空闲",
  statusRunning: "运行中",
  statusCompleted: "已完成",
  statusCancelled: "已取消",
  statusFailed: "失败",
};

const en: Messages = {
  appName: "ai-harness",
  workspace: "Workspace",
  dark: "Dark",
  light: "Light",
  newSession: "+ New Session",
  cancel: "Cancel",
  create: "Create",
  creating: "Creating...",
  sessionIdPlaceholder: "session id (e.g. demo-1)",
  optionalTitlePlaceholder: "optional title",
  noProviders: "No providers",
  noEnabledModels: "No enabled models",
  sessionsHeading: "Sessions",
  loadingSessions: "Loading sessions...",
  noSessions: "No sessions yet.",
  settings: "Settings",
  deleteSessionLabel: (id) => `Delete ${id}`,
  stop: "Stop",
  stopping: "Stopping...",
  send: "Send",
  sending: "Sending...",
  messagePlaceholder: "Message...",
  selectSessionPlaceholder: "Select a session first...",
  emptyTitle: "ai-harness-rs",
  emptySubtitle: "Create or select a session from the sidebar to begin a conversation.",
  loadingConversation: "Loading conversation...",
  startConversation: "Send a message to start this session.",
  reasoning: "Reasoning",
  streamingLabel: "assistant · streaming",
  close: "Close",
  providersTab: "Providers",
  credentialsTab: "Credentials",
  configuredProviders: "Configured Providers",
  noProvidersConfigured: "No providers configured yet. Add one below using openai_responses.",
  addProvider: "Add Provider",
  editProvider: (id) => `Edit Provider: ${id}`,
  cancelEdit: "Cancel Edit",
  providerId: "Provider ID",
  displayName: "Display Name",
  protocol: "Protocol",
  baseUrl: "Base URL",
  credentialId: "Credential ID",
  credentialIdHint: "Reference name only (e.g. openai-key), not the secret",
  apiKeyLabel: "API Key (optional, saved to credentials)",
  apiKeyPlaceholder: "sk-... (write-only, never displayed)",
  models: "Models",
  autoDiscover: "Auto Discover",
  discovering: "Discovering...",
  addModel: "+ Add Model",
  modelIdPlaceholder: "model id (e.g. gpt-4.1)",
  modelNamePlaceholder: "display name",
  enabled: "on",
  defaultModelOptional: "Default Model ID (optional)",
  defaultModelPlaceholder: "defaults to first model",
  createProvider: "Create Provider",
  saveChanges: "Save Changes",
  saving: "Saving...",
  edit: "Edit",
  delete: "Delete",
  referencedByProviders: "Referenced by Providers",
  check: "Check",
  configured: "Configured",
  notConfigured: "Not configured",
  saveSecret: "Save Secret",
  remove: "Remove",
  discoveredCount: (count) => `Discovered ${count} models.`,
  noModelsReturned: "No models returned by upstream endpoint.",
  needBaseUrl: "Please enter a Base URL before discovering models.",
  needOneModel: "Please add at least one model.",
  apiKeyInCredIdHint: "It looks like an API key was entered in Credential ID. Put the key in the API Key field instead.",
  providerCreated: (id) => `Created provider "${id}".`,
  providerUpdated: (id) => `Updated provider "${id}".`,
  providerDeleted: (id) => `Deleted provider "${id}".`,
  credentialSaved: (id) => `Saved credential "${id}".`,
  credentialRemoved: (id) => `Removed credential "${id}".`,
  protocolResponses: "OpenAI Responses (Supported)",
  protocolChatShelved: "OpenAI Chat (Shelved)",
  protocolAnthropicShelved: "Anthropic Messages (Shelved)",
  protocolGeminiShelved: "Gemini GenerateContent (Shelved)",
  statusIdle: "idle",
  statusRunning: "running",
  statusCompleted: "completed",
  statusCancelled: "cancelled",
  statusFailed: "failed",
};

export const dictionaries: Record<Locale, Messages> = { zh, en };

export function turnStatusLabel(
  status: "idle" | "running" | "completed" | "cancelled" | "failed",
  t: Messages,
): string {
  switch (status) {
    case "idle":
      return t.statusIdle;
    case "running":
      return t.statusRunning;
    case "completed":
      return t.statusCompleted;
    case "cancelled":
      return t.statusCancelled;
    case "failed":
      return t.statusFailed;
  }
}
