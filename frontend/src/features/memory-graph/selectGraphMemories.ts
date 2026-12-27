import type { MemoryItem } from '../../types/memory'

export function selectGraphMemories(memories: MemoryItem[], longTermOnly: boolean): MemoryItem[] {
  return longTermOnly ? memories.filter((memory) => memory.durability === 'long_term') : memories
}
