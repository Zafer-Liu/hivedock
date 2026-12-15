import type { TFunction } from 'i18next'
import type { SkillPublishResult } from '../../types/skill'
import { SOURCES } from './sources'

export function deploymentSummary(deployments: SkillPublishResult['deployments'], t: TFunction) {
  return deployments.map((result) => {
    const agent = SOURCES.find(({ id }) => id === result.target)?.label ?? result.target
    if (result.state === 'failed') return t('skills.syncAgentFailed', { agent, error: result.error })
    return t(result.state === 'unchanged' ? 'skills.syncAgentUnchanged' : 'skills.syncAgentDone', { agent, path: result.path })
  }).join(t('skills.adjustPartsJoiner'))
}
