import * as Updates from 'expo-updates';
import { useState } from 'react';
import { t } from './text';

/** Downloads the interface that `npm run publish` serves in the home network, and starts it. */
export function useUpdate() {
  const [state, setState] = useState<string | null>(null);
  const run = async () => {
    try {
      setState(t('update_checking'));
      const { isAvailable } = await Updates.checkForUpdateAsync();
      if (!isAvailable) return setState(t('update_none'));
      setState(t('update_loading'));
      await Updates.fetchUpdateAsync();
      await Updates.reloadAsync();
    } catch (error) {
      console.warn('update', error);
      setState(t('update_failed'));
    }
  };
  return { state, run };
}

/** `address` is where the computer was told to serve, like `192.168.1.9:8790`. */
export const setUpdateAddress = (address: string) =>
  Updates.setUpdateURLAndRequestHeadersOverride({ updateUrl: `http://${address.replace(/^https?:\/\//, '').replace(/\/.*$/, '')}/manifest`, requestHeaders: {} });
