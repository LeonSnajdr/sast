<template>
    <VContainer class="h-100 position-relative">
        <VCard v-if="searchOpen" style="position: absolute; top: 10px; right: 10px; width: 400px; z-index: 100">
            <VTextField
                v-model="searchQuery"
                @keydown.enter.prevent="onSearchEnter"
                @keydown.esc.prevent="searchClose()"
                :placeholder="$t('search.filter')"
                density="compact"
                variant="solo"
                autofocus
            >
                <template #append-inner>
                    <VIconBtn @click="searchFindPrevious()" icon="mdi-chevron-up" size="small" />
                    <VIconBtn @click="searchFindNext()" icon="mdi-chevron-down" size="small" />
                    <VIconBtn @click="searchClose()" icon="mdi-close" size="small" />
                </template>
            </VTextField>
        </VCard>
        <div ref="termElement" class="h-100 overflow-hidden" />
    </VContainer>
</template>

<script setup lang="ts">
import "@xterm/xterm/css/xterm.css";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { SerializeAddon } from "@xterm/addon-serialize";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { openUrl } from "@tauri-apps/plugin-opener";
import { platform } from "@tauri-apps/plugin-os";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { SearchAddon } from "@xterm/addon-search";

const route = useRoute("index-project-id-terminal-terminalId");

const theme = useTheme();
const notify = useNotify();
const { t } = useI18n();
const isWindows = platform() === "windows";

const termElement = ref<HTMLDivElement>();

let terminal: Terminal;

const fitAddon = new FitAddon();
const webLinksAddon = new WebLinksAddon((_, uri) => {
    openUrl(uri);
});
const serializeAddon = new SerializeAddon();
const searchAddon = new SearchAddon();

const searchOpen = ref(false);
const searchQuery = ref("");

let cleanup = () => {};
let isTerminalBeingClosed = false;
let isHistoryBeingRestored = true;
// Without the shipped ConPTY on Windows the backend keeps the column count, only the rows follow the window size
let columnsResizable = true;

onMounted(async () => {
    const openContract = await loadOpenContract();

    if (!openContract) return;

    // Vuetify 4 types theme colors as string | number | color object, the terminal colors in vuetify.config.ts are hex strings
    const terminalColors = theme.current.value.colors as Readonly<Record<string, string>>;

    terminal = new Terminal({
        cursorStyle: "bar",
        cursorInactiveStyle: "none",
        fontSize: 16,
        theme: {
            background: terminalColors["terminal-background"],
            foreground: terminalColors["terminal-foreground"],
            cursor: terminalColors["terminal-cursor"],
            selectionForeground: terminalColors["terminal-selectionForeground"],
            selectionBackground: terminalColors["terminal-selectionBackground"],
            selectionInactiveBackground: terminalColors["terminal-selectionInactiveBackground"],
            white: terminalColors["terminal-white"],
            brightWhite: terminalColors["terminal-brightWhite"],
            black: terminalColors["terminal-black"],
            brightBlack: terminalColors["terminal-brightBlack"],
            blue: terminalColors["terminal-blue"],
            brightBlue: terminalColors["terminal-brightBlue"],
            cyan: terminalColors["terminal-cyan"],
            brightCyan: terminalColors["terminal-brightCyan"],
            green: terminalColors["terminal-green"],
            brightGreen: terminalColors["terminal-brightGreen"],
            magenta: terminalColors["terminal-magenta"],
            brightMagenta: terminalColors["terminal-brightMagenta"],
            red: terminalColors["terminal-red"],
            brightRed: terminalColors["terminal-brightRed"],
            yellow: terminalColors["terminal-yellow"],
            brightYellow: terminalColors["terminal-brightYellow"]
        },
        cols: openContract.size.cols,
        rows: openContract.size.rows,
        windowsPty: isWindows ? { backend: "conpty" } : undefined,
        scrollback: 30000
    });

    terminal.loadAddon(fitAddon);
    terminal.loadAddon(webLinksAddon);
    terminal.loadAddon(serializeAddon);
    terminal.loadAddon(searchAddon);

    terminal.attachCustomKeyEventHandler((event: KeyboardEvent) => {
        const isNewTabAction = event.ctrlKey && event.code === "KeyT" && event.type === "keydown";
        const isCloseTabAction = event.ctrlKey && event.code === "KeyW" && event.type === "keydown";
        const isFindAction = event.ctrlKey && event.shiftKey && event.code === "KeyF" && event.type === "keydown";

        const isCtrlC = event.ctrlKey && event.code === "KeyC" && event.type === "keydown";
        const isTextSelected = terminal.getSelection();
        const isCopyAction = isCtrlC && isTextSelected;

        return !isCopyAction && !isNewTabAction && !isCloseTabAction && !isFindAction;
    });

    const historyRestored = new Promise<void>((resolve) => terminal.write(openContract.history, resolve));

    terminal.open(termElement.value!);

    terminal.onData((data) => {
        // The history contains queries the shell already got answered, answering them again would end up as input
        if (isHistoryBeingRestored) return;

        writeToTerminal(data);
    });

    const unlistenResize = await getCurrentWindow().onResized(
        lodDebounce(() => {
            resizeTerminal();
        }, 500)
    );

    const unlistenTerminalShellReadEvent = await events.terminalShellReadEvent.listen(async (eventData) => {
        if (eventData.payload.id !== route.params.terminalId) return;

        terminal.write(eventData.payload.data);
    });

    const unlistenTerminalClosedEvent = await events.terminalClosedEvent.listen((event) => {
        if (event.payload !== route.params.terminalId) return;

        isTerminalBeingClosed = true;

        navigateTo({ name: "index-project-id-terminal" });
    });

    cleanup = () => {
        unlistenResize();
        unlistenTerminalShellReadEvent();
        unlistenTerminalClosedEvent();
        terminal.dispose();
    };

    terminal.focus();

    // The history was written for the size of the shell, it has to be restored completely before the size changes
    await historyRestored;
    isHistoryBeingRestored = false;

    const dims = fitAddon.proposeDimensions();
    const colsChanged = columnsResizable && dims?.cols != openContract.size.cols;
    const sizeChanged = colsChanged || dims?.rows != openContract.size.rows;
    if (sizeChanged) {
        resizeTerminal();
    }
});

onBeforeUnmount(async () => {
    await replaceTerminalHistory();
    cleanup();
});

const loadOpenContract = async () => {
    const openResult = await commands.terminalGetOneOpen(route.params.terminalId);

    if (openResult.status === "error") {
        notify.error(t("terminal.open.error"), { error: openResult.error });
        return;
    }

    columnsResizable = openResult.data.columnsResizable;

    return { history: openResult.data.history, size: openResult.data.shellSize };
};

const writeToTerminal = async (data: string) => {
    const writeResult = await commands.terminalShellWrite(route.params.terminalId, data);
    if (writeResult.status === "error") {
        console.error("failed to write data");
    }
};

const resizeTerminal = lodDebounce(async () => {
    const dims = fitAddon.proposeDimensions();

    if (!dims) return;

    terminal.resize(columnsResizable ? dims.cols : terminal.cols, dims.rows);

    const resizeResult = await commands.terminalShellResize(route.params.terminalId, {
        cols: terminal.cols,
        rows: terminal.rows
    });

    if (resizeResult.status === "error") {
        console.error("Error while resizing terminal");
        return;
    }
}, 500);

const replaceTerminalHistory = async () => {
    if (isTerminalBeingClosed) return;

    const serialize = serializeAddon.serialize();

    const replaceResult = await commands.terminalReplaceHistory(route.params.terminalId, serialize);
    if (replaceResult.status === "error") {
        console.error("failed to replace temrinal history", replaceResult.error);
    }
};

useHotkey("cmd+shift+f", () => (searchOpen.value = true), { inputs: true });

const searchFindNext = () => {
    if (!searchQuery.value) return;
    searchAddon.findNext(searchQuery.value);
};

const searchFindPrevious = () => {
    if (!searchQuery.value) return;
    searchAddon.findPrevious(searchQuery.value);
};

const onSearchEnter = (event: KeyboardEvent) => {
    if (event.shiftKey) {
        searchFindPrevious();
    } else {
        searchFindNext();
    }
};

const searchClose = () => {
    searchAddon.clearDecorations();
    searchQuery.value = "";
    searchOpen.value = false;
    terminal.focus();
};
</script>
