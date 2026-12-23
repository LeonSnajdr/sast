<template>
    <div class="h-100 overflow-auto">
        <NuxtPage v-if="isInitialized" />
    </div>
</template>

<script setup lang="ts">
const presentation = usePresentation();

const settingStore = useSettingStore();
const updateStore = useUpdateStore();
const projectStore = useProjectStore();
const terminalStore = useTerminalStore();

const { setting } = storeToRefs(settingStore);

const isInitialized = ref(false);

// The settings are outside of the project page, but terminals still change meanwhile
const listening = Promise.all([
    useBackendEvent(events.terminalClosedEvent, terminalStore.closed),
    useBackendEvent(events.terminalShellStatusChangedEvent, terminalStore.statusChanged)
]);

onBeforeMount(async () => {
    initialize();
});

const initialize = async () => {
    const settingResult = await commands.settingGetDefault();

    if (settingResult.status == "error") {
        return await navigateTo({ name: "error" });
    }

    if (settingResult.data == null) {
        return await navigateTo({ name: "initialize" });
    }

    setting.value = settingResult.data!;

    presentation.applySetting();

    checkForUpdate();

    await projectStore.loadAllProjects();
    await listening;

    isInitialized.value = true;
};

const checkForUpdate = async () => {
    await updateStore.loadUpdate();
    updateStore.notifyIfUpdateIsAvailable();
};

useHotkey(
    "cmd+,",
    () => navigateTo({ name: "index-setting-index-presentation" }),
    { inputs: true }
);
</script>
