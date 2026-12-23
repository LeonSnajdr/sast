<template>
    <div class="position-absolute bottom-0 right-0 ma-4 d-flex flex-column ga-2" style="width: 500px; z-index: 9999">
        <template v-for="notification in notifications" :key="notification.id">
            <VAlert :borderColor="notification.type" border="start" class="mb-2 elevation-1" color="surface" density="compact">
                <div>{{ notification.text }}</div>
                <div v-if="notification.expanded" class="text-medium-emphasis text-body-small">{{ notification.expandableText }}</div>
                <div v-if="notification.actions" class="d-flex ga-1">
                    <span
                        v-for="action in notification.actions"
                        :key="action.text"
                        @click.stop="actionClicked(notification, action)"
                        class="text-body-small text-decoration-underline"
                    >
                        {{ action.text }}
                    </span>
                </div>
                <template #append>
                    <BaseBtnExpand v-if="notification.expandableText" v-model="notification.expanded" />
                    <VIconBtn @click="notification.remove()" icon="mdi-close" />
                </template>
            </VAlert>
        </template>
    </div>
</template>

<script setup lang="ts">
const { notifications } = useNotify();

const actionClicked = (notification: NotificationModel, action: NotificationActionModel) => {
    if (action.closeOnClick) {
        notification.remove();
    }

    action.action();
};
</script>
