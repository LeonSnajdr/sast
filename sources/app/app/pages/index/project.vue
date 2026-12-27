<template>
    <ProjectWindowBarContent />
    <NuxtPage />
</template>

<script setup lang="ts">
const { switchProjectDebounced } = useProject();

const terminalStore = useTerminalStore();
const projectStore = useProjectStore();

const { allProjects } = storeToRefs(projectStore);

const hotkeyCleanups: (() => void)[] = [];

const listening = Promise.all([
    useBackendEvent(events.terminalCreatedEvent, terminalStore.created),
    useBackendEvent(events.terminalUpdatedEvent, terminalStore.updated)
]);

onBeforeMount(async () => {
    await listening;
    await terminalStore.loadAll();
});

const cleanupHotkeys = () => {
    for (const cleanup of hotkeyCleanups) {
        cleanup();
    }
};

const setupHotkeys = () => {
    cleanupHotkeys();

    for (const project of allProjects.value) {
        if (!project.quickSwitchKeybind) continue;

        const cleanup = useHotkey(project.quickSwitchKeybind, async () => await switchProjectDebounced(project), { inputs: true });

        hotkeyCleanups.push(cleanup);
    }
};

onBeforeMount(() => {
    setupHotkeys();
});

onBeforeUnmount(cleanupHotkeys);

watch(allProjects, setupHotkeys);
</script>
