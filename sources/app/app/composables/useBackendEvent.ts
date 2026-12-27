import type { EventCallback, UnlistenFn } from "@tauri-apps/api/event";

export const useBackendEvent = async <T>(event: { listen: (callback: EventCallback<T>) => Promise<UnlistenFn> }, handler: (payload: T) => void) => {
    const listening = event.listen((eventData) => handler(eventData.payload));

    onBeforeUnmount(async () => (await listening)());

    await listening;
};
