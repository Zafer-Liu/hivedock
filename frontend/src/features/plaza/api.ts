import { invoke } from '@tauri-apps/api/core'
import { open } from '@tauri-apps/plugin-dialog'
import type {
  HivePlazaAccount,
  PlazaCardCanonical,
  PlazaCardPreview,
  PlazaCatalog,
  PlazaComment,
  PlazaDocumentImport,
  PlazaInstalledCard,
  PlazaFavoriteResult,
  PlazaLikeResult,
  PlazaOnlineResult,
  PlazaSkillImport,
  PlazaSplitItem,
} from '../../types/plaza'
import type { MarketplaceCatalog, MarketplaceSkillPreview, SkillItem } from '../../types/skill'

/**
 * 蜂巢广场的全部后端调用。页面与组件只依赖这一层：Tauri 命令名、参数形状
 * 与返回值都在这里收口，UI 不直接 invoke。
 */
export const plazaApi = {
  // ── 账号 ──────────────────────────────────────────────
  account: () => invoke<HivePlazaAccount>('hive_plaza_account'),
  login: (identity: string, password: string) =>
    invoke<HivePlazaAccount>('hive_plaza_login', { identity, password }),
  verify: () => invoke<HivePlazaAccount>('hive_plaza_verify'),
  logout: () => invoke<HivePlazaAccount>('hive_plaza_logout'),
  setServer: (url: string | null) => invoke<HivePlazaAccount>('hive_plaza_set_server', { url }),

  // ── 卡片 ──────────────────────────────────────────────
  cardPreview: (cardJson: string) =>
    invoke<PlazaCardPreview>('hive_plaza_card_preview', { cardJson }),
  cardInstall: (cardJson: string, items: PlazaSplitItem[], topicIds: string[], newTopics: string[], origin: 'published' | 'imported') =>
    invoke<PlazaInstalledCard>('hive_plaza_card_install', { cardJson, items, topicIds, newTopics, origin }),
  cardSave: (cardJson: string, origin: 'published' | 'imported') =>
    invoke<PlazaInstalledCard>('hive_plaza_card_save', { cardJson, origin }),
  splitCard: (cardJson: string) =>
    invoke<PlazaSplitItem[]>('hive_plaza_card_split', { cardJson }),
  async pickSkillFiles(folder: boolean, existing: PlazaSkillImport['skill_files'] = []) {
    const picked = folder ? await open({ directory: true }) : await open({ multiple: true })
    if (!picked) return null
    const paths = typeof picked === 'string' ? [picked] : picked
    const result = await invoke<PlazaSkillImport>('hive_plaza_skill_import', { paths, folder })
    if (!folder) {
      const merged = new Map(existing.map((file) => [file.path, file]))
      for (const file of result.skill_files) merged.set(file.path, file)
      result.skill_files = [...merged.values()]
    }
    return result
  },
  installSkill: (cardJson: string, name: string, includeFiles: boolean) =>
    invoke<string>('hive_plaza_install_skill', { cardJson, name: name.trim() || null, includeFiles }),
  cardList: () => invoke<PlazaInstalledCard[]>('hive_plaza_card_list'),
  publishedList: () => invoke<PlazaInstalledCard[]>('hive_plaza_published_list'),
  cardUninstall: (cardId: string) =>
    invoke<number>('hive_plaza_card_uninstall', { cardId }),
  canonicalize: (cardJson: string) =>
    invoke<PlazaCardCanonical>('hive_plaza_card_canonicalize', { cardJson }),
  exportCard: (path: string, cardJson: string) =>
    invoke<string>('hive_plaza_card_export', { path, cardJson }),

  // ── 在线广场 ──────────────────────────────────────────
  onlineCatalog: (query = '', limit = 20, offset = 0) =>
    invoke<PlazaCatalog>('hive_plaza_online_catalog', { query: query.trim() || null, limit, offset }),
  onlinePublish: (cardJson: string) =>
    invoke<PlazaOnlineResult>('hive_plaza_online_publish', { cardJson }),
  onlineDelete: (cardId: string) =>
    invoke<PlazaOnlineResult>('hive_plaza_online_delete', { cardId }),
  onlineLike: (cardId: string, liked: boolean) =>
    invoke<PlazaLikeResult>('hive_plaza_online_like', { cardId, liked }),
  onlineFavorite: (cardId: string, favorited: boolean) =>
    invoke<PlazaFavoriteResult>('hive_plaza_online_favorite', { cardId, favorited }),
  onlineComments: (cardId: string) =>
    invoke<PlazaComment[]>('hive_plaza_online_comments', { cardId }),
  onlineComment: (cardId: string, content: string) =>
    invoke<PlazaComment>('hive_plaza_online_comment', { cardId, content }),
  onlineCommentDelete: (cardId: string, commentId: number) =>
    invoke<void>('hive_plaza_online_comment_delete', { cardId, commentId }),

  // ── 官方技能（OpenAI 插件仓库 / Anthropic 技能仓库） ──────
  marketplaceList: (refresh = false) =>
    invoke<MarketplaceCatalog>('skill_marketplace_list', { refresh }),
  marketplacePreview: (source: string, skillId: string) =>
    invoke<MarketplaceSkillPreview>('skill_marketplace_preview', { source, skillId }),
  marketplaceInstall: (source: string, skillId: string) =>
    invoke<SkillItem>('skill_marketplace_install', { source, skillId }),

  // ── 文档 ──────────────────────────────────────────────
  documentImport: (path: string) =>
    invoke<PlazaDocumentImport>('hive_plaza_document_import', { path }),
}
