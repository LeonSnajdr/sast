<template>
    <VBtn :to="{ name: 'index-project-id-terminal-terminalId', params: { id: route.params.id, terminalId: terminal.id } }" class="ml-2 px-2 text-body-medium font-weight-medium" style="line-height: normal">
        <template #prepend>
            <div class="d-flex ga-1">
                <TerminalShellStatusBadge :shellStatus="terminal.shellStatus" offsetX="-2" offsetY="-2">
                    <VIcon :icon="shellIcon" color="info" />
                </TerminalShellStatusBadge>

                <VBtn v-if="terminal.task" @click.prevent.stop size="20" variant="plain">
                    <VIcon icon="mdi-checkbox-marked-circle-outline" size="small" />
                    <VMenu activator="parent" openOnHover>
                        <VList>
                            <VListItem :subtitle="$t('action.restart.description', { name: terminal.task.name })" :title="$t('action.restart')">
                                <template #prepend>
                                    <TaskActionRestart :task="terminal.task" class="mr-2" />
                                </template>
                            </VListItem>
                        </VList>
                    </VMenu>
                </VBtn>
            </div>
        </template>
        <span class="text-truncate" style="max-width: 150px">{{ terminal.name }}</span>
        <template #append>
            <TerminalActionClose :terminal />
        </template>
    </VBtn>
</template>

<script setup lang="ts">
import { platform } from "@tauri-apps/plugin-os";

defineProps<{
    terminal: TerminalInfoContract;
}>();

const shellIcon = platform() === "windows" ? "mdi-powershell" : "mdi-console";

const route = useRoute("index-project-id-terminal-terminalId");
</script>
