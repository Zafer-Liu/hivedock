/** 蜂巢广场账号状态（与 src-tauri/src/hive_plaza.rs 的 HivePlazaAccount 对应，不含任何凭证）。 */
export interface HivePlazaAccount {
  server_url: string
  is_default_server: boolean
  signed_in: boolean
  email: string | null
  display_name: string | null
  role: string | null
  logged_in_at: string | null
  /** 本次校验发现服务端会话已失效，本地登录状态已清除。 */
  session_expired: boolean
  register_url: string
}

export interface PlazaSkillFile {
  /** 技能根目录下的相对路径，绝不包含发布者的本机绝对路径。 */
  path: string
  content: string
}

export interface PlazaSkillImport {
  title: string
  summary: string
  body_md: string | null
  skill_files: PlazaSkillFile[]
}

/** 卡片格式 hivedock.plaza.card/v1（与 src-tauri/src/hive_plaza_cards.rs 对应）。 */
export interface PlazaCard {
  schema: string
  id: string
  version: number
  kind: 'memory'
  title: string
  summary: string
  when_to_use: string
  author: { name: string; url: string } | null
  license: string
  suggested_topics: string[]
  items: Array<{ content: string; memory_type: string }>
  body_md: string
  skill_files?: PlazaSkillFile[]
}

export interface PlazaTopicOption {
  id: string
  name: string
  memory_count: number
}

export interface PlazaCardPreview {
  card: PlazaCard
  content_sha256: string
  warnings: string[]
  installed: { version: number; same_content: boolean } | null
  topics: PlazaTopicOption[]
  suggested_topic_ids: string[]
  suggested_new_topics: string[]
}

export interface PlazaInstalledCard {
  card_id: string
  version: number
  content_sha256: string
  title: string
  summary: string
  when_to_use: string
  /** 卡片正文（Markdown），只用于阅读，不写入记忆。 */
  body_md: string
  /** 规范化后的卡片原文，供编辑器回填与重新发布。 */
  card_json: string
  author_name: string | null
  license: string
  item_count: number
  memory_count: number
  topics: PlazaTopicOption[]
  installed_at: string
  updated_at: string
  /** published：本机发布；imported：从文件或他人分享获取。 */
  origin: 'published' | 'imported'
  /** 本机发布过这张卡（可与「已获取」同时成立）。 */
  published: boolean
}

export interface PlazaCardCanonical {
  card: PlazaCard
  /** 规范化后的标准 JSON，导出时原样写入。 */
  card_json: string
  content_sha256: string
  warnings: string[]
}

export interface PlazaDocumentImport {
  format: 'markdown' | 'text' | 'docx' | 'rtf' | 'doc-heuristic'
  title: string
  body_md: string
  suggested_items: string[]
  notice: string | null
}

export interface PlazaSplitItem {
  content: string
  memory_type: string
}

export interface PlazaCatalogItem {
  id: string
  title: string
  summary: string
  author_name: string
  version: number
  content_sha256: string
  created_at: string
  updated_at: string
  card_json: string
  likes: number
  favorites: number
  comments: number
  liked: boolean
  favorited: boolean
}

export interface PlazaLikeResult {
  likes: number
  liked: boolean
}

export interface PlazaFavoriteResult {
  favorites: number
  favorited: boolean
}

export interface PlazaComment {
  id: number
  author_name: string
  content: string
  created_at: string
  mine: boolean
}

export interface PlazaCatalog {
  items: PlazaCatalogItem[]
  total: number
}

export interface PlazaOnlineResult {
  status: 'published' | 'updated' | 'deleted' | 'not_found' | 'not_signed_in'
}

/** 广场获取的记忆 id 前缀（与 telemetry_store::PLAZA_MEMORY_ID_PREFIX 一致）。 */
export const PLAZA_MEMORY_ID_PREFIX = 'plaza:'

/** 编辑器里尚未写入卡片的条目。 */
export interface PlazaDraftItem {
  content: string
  memory_type: string
}

/** ASCII 标题转 slug；不足 3 个字符（如中文标题）时返回空串。 */
export function cardSlug(title: string) {
  const slug = title
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 48)
  return slug.length >= 3 ? slug : ''
}

/** 稳定哈希（FNV-1a）：同一标题每次发布会得到同一个卡片 ID，便于更新而不是重复。 */
function stableTitleHash(value: string) {
  let hash = 0x811c9dc5
  for (const character of value) {
    hash ^= character.codePointAt(0) ?? 0
    hash = Math.imul(hash, 0x01000193)
  }
  return (hash >>> 0).toString(36)
}

/** 由标题生成合法的卡片 id：ASCII 标题转 slug，其余用标题哈希兜底。 */
export function suggestCardId(title: string) {
  return cardSlug(title) || `card-${stableTitleHash(title.trim())}`
}
