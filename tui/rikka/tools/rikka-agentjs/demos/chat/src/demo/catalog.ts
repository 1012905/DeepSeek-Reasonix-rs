import { ModelCatalogStore, type CatalogStorage } from '@rikka-agentjs/chat-react'

/** 聊天演示不落盘：模型目录与密钥只活在当前页面 */
function memoryStorage(): CatalogStorage {
  const values = new Map<string, string>()
  return {
    getItem: (key) => values.get(key) ?? null,
    setItem: (key, value) => {
      values.set(key, value)
    },
  }
}

export const demoCatalog = new ModelCatalogStore(memoryStorage())
