import { defineConfig } from 'vite'
import { viteSingleFile } from 'vite-plugin-singlefile'

// 1 枚の HTML(JS・CSS・Leaflet を埋め込む)を作り、Rust が include_str! で読む場所に置く
export default defineConfig({
  plugins: [viteSingleFile()],
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    assetsInlineLimit: 100_000_000,
  },
})
