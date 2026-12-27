<template>
    <VBtnToggle v-model="options" @click.stop.prevent density="compact" multiple>
        <VBtn :value="TaskSetTaskOptions.Blocking" v-tooltip:top="$t('taskSetTask.field.blocking.info')">
            <VIcon icon="mdi-timer-sand" />
            <span v-if="mdAndUp" class="text-body-small">{{ $t("taskSetTask.field.blocking") }}</span>
        </VBtn>
        <VBtn :value="TaskSetTaskOptions.JumpInto" v-tooltip:top="$t('taskSetTask.field.jumpInto')">
            <VIcon icon="mdi-debug-step-into" />
        </VBtn>
    </VBtnToggle>
</template>

<script setup lang="ts">
const taskSetTask = defineModel<TaskSetTaskInfoContract>({ required: true });

const { mdAndUp } = useDisplay();

enum TaskSetTaskOptions {
    Blocking = "Blocking",
    JumpInto = "JumpInto"
}

const options = computed({
    get() {
        const values: string[] = [];
        if (taskSetTask.value.blocking) values.push(TaskSetTaskOptions.Blocking);
        if (taskSetTask.value.jumpInto) values.push(TaskSetTaskOptions.JumpInto);

        return values;
    },
    set(newValues) {
        taskSetTask.value.blocking = newValues.includes(TaskSetTaskOptions.Blocking);
        taskSetTask.value.jumpInto = newValues.includes(TaskSetTaskOptions.JumpInto);
    }
});
</script>
