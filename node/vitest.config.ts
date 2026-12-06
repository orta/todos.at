import { defineConfig } from 'vitest/config'

export default defineConfig({
  test: {
    include: ['test/**/*.test.ts', 'test/**/*.test.tsx'],
    // Long property runs (`FC_RUNS`) take as long as they take.
    testTimeout: process.env.FC_RUNS ? 24 * 3600_000 : 120_000,
  },
})
