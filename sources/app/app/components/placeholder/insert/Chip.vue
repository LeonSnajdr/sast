<template>
    <VChip @click:close.prevent="props.destroy()" :color="''" class="mx-1" variant="tonal" closable>
        <template #prepend>
            <PlaceholderIcon :visibility="props.item.placeholderVisibility!" class="ml-n1 mr-1" />
        </template>
        <span class="text-truncate">{{ props.item.placeholderName }}</span>
    </VChip>
</template>

<script setup lang="ts">
import type { InsertProps } from "vue-text-insert";

const props = defineProps<InsertProps<PlaceholderInsertTileContract>>();
</script>

<style scoped>
/* Keeps the close button of long names visible */
:deep(.v-chip__content) {
    min-width: 0;
}
</style>
