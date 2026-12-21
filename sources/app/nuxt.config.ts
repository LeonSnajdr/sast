// https://nuxt.com/docs/api/configuration/nuxt-config
export default defineNuxtConfig({
    compatibilityDate: "2025-07-21",
    devtools: { enabled: true },
    ssr: false,
    devServer: { host: process.env.TAURI_DEV_HOST || "localhost" },
    vite: {
        clearScreen: false,
        envPrefix: ["VITE_", "TAURI_"],
        server: {
            strictPort: true
        },
        // Overlays inside dialogs stack correctly in dev mode only if Vite bundles them together
        // https://vuetifyjs.com/en/getting-started/upgrade-guide/#vite-overlay-z-index-in-dev-mode
        optimizeDeps: {
            include: [
                "vuetify/components/VOverlay",
                "vuetify/components/VDialog",
                "vuetify/components/VMenu",
                "vuetify/components/VSelect",
                "vuetify/components/VTooltip"
            ]
        }
    },
    experimental: {
        typedPages: true
    },
    modules: ["@nuxt/eslint", "@nuxtjs/i18n", "vuetify-nuxt-module", "@pinia/nuxt", "pinia-plugin-persistedstate/nuxt", "@vueuse/nuxt"],
    i18n: {
        locales: [
            {
                code: "en",
                name: "English"
            },
            {
                code: "de",
                name: "Deutsch"
            }
        ],
        defaultLocale: "en",
        strategy: "no_prefix"
    },
    css: ["~/assets/styles/global.scss"],
    vuetify: {
        moduleOptions: {
            styles: {
                configFile: "./assets/styles/settings.scss"
            }
        },
        vuetifyOptions: "./vuetify.config.ts"
    },
    vueuse: {
        autoImports: true
    },
    piniaPluginPersistedstate: {
        storage: "localStorage"
    },
    imports: {
        presets: [
            {
                from: "lodash",
                imports: [
                    { name: "cloneDeep", as: "lodCloneDeep" },
                    { name: "maxBy", as: "lodMaxBy" },
                    { name: "orderBy", as: "lodOrderBy" },
                    { name: "debounce", as: "lodDebounce" },
                    { name: "trim", as: "lodTrim" },
                    { name: "some", as: "lodSome" },
                    { name: "filter", as: "lodFilter" },
                    { name: "union", as: "lodUnion" },
                    { name: "after", as: "lodAfter" },
                    { name: "assign", as: "lodAssign" },
                    { name: "findLast", as: "lodFindLast" },
                    { name: "remove", as: "lodRemove" }
                ]
            },
            {
                from: "@vueuse/integrations/useFuse",
                imports: [{ name: "useFuse", as: "useFuse" }]
            }
        ]
    }
});
