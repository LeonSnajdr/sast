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

const ACKNOWLEDGE_LENGTH = 128 * 1024;
// Changing the columns rewraps the whole history, which gets too slow for every frame
const FLUENT_COLUMNS_MAX_LINES = 5000;

const route = useRoute("index-project-id-terminal-terminalId");
const terminalId = route.params.terminalId;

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

let columnsResizable = true;
let isSendingSize = false;

let isUnmounted = false;
const disposers: (() => void)[] = [];
const onDispose = (dispose: () => void) => (isUnmounted ? dispose() : disposers.push(dispose));

const listening = useBackendEvent(events.terminalClosedEvent, (id) => {
    if (id === terminalId) navigateTo({ name: "index-project-id-terminal" });
});

onMounted(async () => {
    await listening;

    if (isUnmounted) return;

    let pendingOutput: string[] | undefined = [];
    const output = new Channel<string>((data) => {
        if (isUnmounted) return;

        if (pendingOutput) {
            pendingOutput.push(data);
        } else {
            writeOutput(data);
        }
    });

    // The backend pauses the shell if too much output is not acknowledged
    let unacknowledgedLength = 0;
    const writeOutput = (data: string) => {
        terminal.write(data, () => {
            unacknowledgedLength += data.length;

            if (isUnmounted || unacknowledgedLength < ACKNOWLEDGE_LENGTH) return;

            commands.terminalAcknowledgeOutput(terminalId, output.id, unacknowledgedLength);
            unacknowledgedLength = 0;
        });
    };

    const openResult = await commands.terminalAttach(terminalId, output);

    if (openResult.status === "error") {
        notify.error(t("terminal.open.error"), { error: openResult.error });
        return;
    }

    onDispose(() => commands.terminalDetach(terminalId, output.id));

    if (isUnmounted) return;

    const openContract = openResult.data;
    columnsResizable = openContract.columnsResizable;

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

    for (const segment of openContract.history) {
        if (segment.Resize) {
            const { cols, rows } = segment.Resize;
            terminal.write("", () => !isUnmounted && terminal.resize(cols, rows));
        } else {
            terminal.write(segment.Data);
        }
    }

    // Runs after the history, its queries must not be answered again
    terminal.write("", () => {
        if (isUnmounted) return;

        terminal.onData(writeToTerminal);
        if (!searchOpen.value) terminal.focus();

        const resizeColumnsDebounced = lodDebounce(() => resizeTerminal(true), 100);
        onDispose(() => resizeColumnsDebounced.cancel());

        const resizeObserver = new ResizeObserver(() => {
            resizeTerminal(terminal.buffer.normal.length <= FLUENT_COLUMNS_MAX_LINES);
            resizeColumnsDebounced();
        });
        resizeObserver.observe(termElement.value!);
        onDispose(() => resizeObserver.disconnect());
    });

    for (const data of pendingOutput) {
        writeOutput(data);
    }
    pendingOutput = undefined;
});

onBeforeUnmount(() => {
    isUnmounted = true;

    for (const dispose of disposers) {
        dispose();
    }
});

const writeToTerminal = async (data: string) => {
    const writeResult = await commands.terminalShellWrite(terminalId, data);
    if (writeResult.status === "error") {
        console.error("failed to write data");
    }
};

const resizeTerminal = (withColumns: boolean) => {
    const dims = fitAddon.proposeDimensions();

    if (!dims || isUnmounted) return;

    const cols = columnsResizable && withColumns ? dims.cols : terminal.cols;

    if (cols === terminal.cols && dims.rows === terminal.rows) return;

    terminal.resize(cols, dims.rows);
    sendSize();
};

// One after the other, parallel commands could arrive in the wrong order
const sendSize = async () => {
    if (isSendingSize) return;

    isSendingSize = true;
    let size;

    do {
        size = { cols: terminal.cols, rows: terminal.rows };
        const resizeResult = await commands.terminalShellResize(terminalId, size);

        if (resizeResult.status === "error") {
            console.error("Error while resizing terminal");
            break;
        }
    } while (size.cols !== terminal.cols || size.rows !== terminal.rows);

    isSendingSize = false;
};

useHotkey("cmd+shift+f", () => (searchOpen.value = !!terminal), { inputs: true });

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
