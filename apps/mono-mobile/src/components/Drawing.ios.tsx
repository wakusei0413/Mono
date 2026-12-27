import { Image } from 'expo-image';
import type { OwnIcon } from './Icon';
import { SYMBOLS } from './symbols';

export function Drawing({ name, size, color }: { name: OwnIcon; size: number; color: string }) {
  return (
    <Image source={`sf:${SYMBOLS[name]}`} contentFit="contain" tintColor={color} style={{ width: size, height: size, fontWeight: '500' }} />
  );
}
