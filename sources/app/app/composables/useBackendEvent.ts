import type { EventCallback, UnlistenFn } from "@tauri-apps/api/event";

/** Listens until the component is unmounted, resolves once it listens */
export const useBackendEvent = async <T>(event: { listen: (callback: EventCallback<T>) => Promise<UnlistenFn> }, handler: (payload: T) => void) => {
    const listening = event.listen((eventData) => handler(eventData.payload));

    onBeforeUnmount(async () => (await listening)());

    await listening;
};
