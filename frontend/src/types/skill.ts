export interface SkillItem {
  source: string
  name: string
  description: string
  path: string
  hash: string
  version: number
  status: 'draft' | 'published'
  assigned_agents: string[]
  /** Skill 目录内打包发布的全部文件（相对路径，含 SKILL.md） */
  files?: string[]
  /** 技能性质：builtin（厂商内置）/ plugin（插件市场安装）/ local（本地
   *  自建或 HiveDock 部署）/ marketplace（技能市场导入）。旧数据缺省
   *  时按 local 处理。 */
  origin?: 'builtin' | 'plugin' | 'local' | 'marketplace' | 'plaza'
}

/** 发布只核对当前技能。装备目标保存在 item 中，实际部署结果按客户端单独返回。 */
export interface SkillPublishResult {
  item: SkillItem
  deployments: Array<
    | { target: string; state: 'synced' | 'unchanged'; path: string }
    | { target: string; state: 'failed'; error: string }
  >
}

export interface SkillSyncPreview {
  target: string
  create: SkillItem[]
  update: SkillItem[]
  unchanged: SkillItem[]
  conflict: SkillItem[]
  /** 已发布、应装备到该 target，但 target 本地无副本的 Skill */
  missing: SkillItem[]
}

export interface SkillDocument {
  item: SkillItem
  content: string
}

/** 一份漂移对比文件：None 表示该侧不存在此文件或非 UTF-8 文本（二进制）。 */
export interface SkillDriftFile {
  path: string
  shared_text: string | null
  local_text: string | null
}

/** 已装备 Agent 在某个已发布 Skill 上的本地同步状态。 */
export interface SkillDriftAgent {
  agent: string
  state: 'in_sync' | 'modified' | 'missing'
  changed_files: number
}

/** 一个已发布 Skill 在全部已装备 Agent 上的漂移总览（「已发布」页仲裁数据）。 */
export interface SkillPublishedDrift {
  source: string
  name: string
  agents: SkillDriftAgent[]
}

/** 采纳 Agent 本地版本后，向其他 Agent 同步的结果。 */
export interface SkillAdoptResult {
  item: SkillItem
  adopted_agent: string
  /** 成功用新共享版本覆盖的 Agent（本地此前无修改）。 */
  synced: string[]
  /** 因自身本地副本也有修改而被跳过、未覆盖的 Agent。 */
  skipped: string[]
}

/** 官方仓库里的一个技能目录；`id` 形如 `<来源>:<目录路径>`，预览与安装都用它定位。 */
export interface MarketplaceSkillRef {
  id: string
  name: string
  path: string
  url: string
  file_count: number
}

/** 官方技能目录的一张卡片：单个技能，或一组技能的合集（OpenAI 官方插件）。 */
export interface MarketplaceSkill {
  id: string
  source: 'openai' | 'anthropic'
  source_label: string
  kind: 'plugin' | 'skill'
  name: string
  description: string
  category: string | null
  repository_url: string
  skill_url: string
  skills: MarketplaceSkillRef[]
}

export interface MarketplaceCatalog {
  items: MarketplaceSkill[]
  fetched_at: string | null
  from_cache: boolean
  /** 每个来源单独报告的加载问题；为空表示全部来源都正常。 */
  warnings: string[]
}

export interface MarketplaceSkillPreview {
  skill: MarketplaceSkillRef
  content: string
  /** 写入共享库时使用的名称：SKILL.md 的 name，缺失或非法时用目录名。 */
  install_name: string
  installed: boolean
  files: string[]
}

/** 卸载已发布技能的结果：移除了哪些 Agent 的副本，哪些副本被保留及原因。 */
export interface SkillUninstallReport {
  removed_from: string[]
  kept: Array<{ target: string; reason: string }>
}
