<template>
    <ProjectDrawer />
    <NuxtPage />
</template>

<script setup lang="ts">
const route = useRoute("index-project-id");

const projectStore = useProjectStore();
const placeholderStore = usePlaceholderStore();
const taskStore = useTaskStore();
const taskSetStore = useTaskSetStore();
const taskSetSessionStore = useTaskSetSessionStore();

definePageMeta({
    // Nuxt silently drops the method shorthand "redirect(to) {}"
    redirect: (to) => {
        const id = (to.params as { id: string }).id;
        return { name: "index-project-id-terminal", params: { id } };
    }
});

await projectStore.openProject(route.params.id);
await Promise.all([
    useBackendEvent(events.taskSetSessionStartedEvent, taskSetSessionStore.loadAll),
    useBackendEvent(events.taskSetSessionFinishedEvent, taskSetSessionStore.loadAll),
    useBackendEvent(events.taskSetSessionUpdatedEvent, taskSetSessionStore.updated)
]);
await Promise.all([placeholderStore.loadAll(), taskStore.loadAll(), taskSetStore.loadAll(), taskSetSessionStore.loadAll()]);
</script>
