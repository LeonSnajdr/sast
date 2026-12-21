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
import { WebLinksAddon } from "@xterm/addon-web-links";
import { SearchAddon } from "@xterm/addon-search";
import { Channel } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { platform } from "@tauri-apps/plugin-os";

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
const searchAddon = new SearchAddon();

const searchOpen = ref(false);
const searchQuery = ref("");

let isHistoryBeingRestored = true;
// Without the shipped ConPTY on Windows the backend keeps the column count, only the rows follow the window size
let columnsResizable = true;

// The page can be left while it is still mounting, everything set up after that is disposed right away
let isUnmounted = false;
const disposers: (() => void)[] = [];
const onDispose = (dispose: () => void) => (isUnmounted ? dispose() : disposers.push(dispose));

onMounted(async () => {
    const terminalId = route.params.terminalId;

    onDispose(
        await events.terminalClosedEvent.listen((event) => {
            if (event.payload !== terminalId) return;

            navigateTo({ name: "index-project-id-terminal" });
        })
    );

    // Output can arrive before the history, it waits until the history is written
    let pendingOutput: string[] | undefined = [];
    const output = new Channel<string>((data) => {
        // The backend can still send output until the detach arrived
        if (isUnmounted) return;

        if (pendingOutput) {
            pendingOutput.push(data);
        } else {
            terminal.write(data);
        }
    });

    const openResult = await commands.terminalAttach(terminalId, output);

    if (openResult.status === "error") {
        notify.error(t("terminal.open.error"), { error: openResult.error });
        return;
    }

    onDispose(() => commands.terminalDetach(terminalId, output.id));

    if (isUnmounted) return;

    const openContract = openResult.data;
    columnsResizable = openContract.columnsResizable;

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
        cols: openContract.historySize.cols,
        rows: openContract.historySize.rows,
        windowsPty: isWindows ? { backend: "conpty" } : undefined,
        scrollback: 30000
    });

    onDispose(() => terminal.dispose());

    terminal.loadAddon(fitAddon);
    terminal.loadAddon(webLinksAddon);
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

    terminal.open(termElement.value!);

    terminal.onData((data) => {
        // The history contains queries the shell already got answered, answering them again would end up as input
        if (isHistoryBeingRestored) return;

        writeToTerminal(data);
    });

    // The history is replayed with the sizes it was written with, so xterm.js wraps it like it did live
    const historyRestored = new Promise<void>((resolve) => {
        for (const segment of openContract.history) {
            if (segment.Resize) {
                const { cols, rows } = segment.Resize;
                terminal.write("", () => terminal.resize(cols, rows));
            } else {
                terminal.write(segment.Data);
            }
        }

        terminal.write("", () => {
            isHistoryBeingRestored = false;
            resolve();
        });
    });

    for (const data of pendingOutput) {
        terminal.write(data);
    }
    pendingOutput = undefined;

    terminal.focus();

    // The size may only change once the history is restored completely
    await historyRestored;

    if (isUnmounted) return;

    const resizeObserver = new ResizeObserver(lodDebounce(resizeTerminal, 100));
    resizeObserver.observe(termElement.value!);
    onDispose(() => resizeObserver.disconnect());
});

onBeforeUnmount(() => {
    isUnmounted = true;

    for (const dispose of disposers) {
        dispose();
    }
});

const writeToTerminal = async (data: string) => {
    const writeResult = await commands.terminalShellWrite(route.params.terminalId, data);
    if (writeResult.status === "error") {
        console.error("failed to write data");
    }
};

const resizeTerminal = async () => {
    const dims = fitAddon.proposeDimensions();

    if (!dims || isUnmounted) return;

    const cols = columnsResizable ? dims.cols : terminal.cols;

    if (cols === terminal.cols && dims.rows === terminal.rows) return;

    terminal.resize(cols, dims.rows);

    const resizeResult = await commands.terminalShellResize(route.params.terminalId, {
        cols: terminal.cols,
        rows: terminal.rows
    });

    if (resizeResult.status === "error") {
        console.error("Error while resizing terminal");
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
