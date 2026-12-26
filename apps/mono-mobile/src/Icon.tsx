import { memo } from 'react';
import { View } from 'react-native';
import Svg, { Path, SvgXml } from 'react-native-svg';
import { HYBRID, LOCAL, useCore, type Account } from './core';
import icons from './shared/icons.json';

export type OwnIcon = keyof typeof icons;
export type IconName = OwnIcon | `brand:${string}`;

export const Icon = memo(function Icon({ name, size, color }: { name: IconName; size: number; color: string }) {
  if (name.startsWith('brand:')) return <BrandIcon provider={name.slice(6)} size={size} color={color} />;
  return (
    <Svg width={size} height={size} viewBox="0 0 24 24">
      {icons[name as OwnIcon].map((path, at) => (
        <Path
          key={at} d={path.d} transform={path.transform || undefined} fill={path.fill ? color : 'none'}
          stroke={path.stroke ? color : 'none'} strokeWidth={path.stroke} strokeLinecap="round" strokeLinejoin="round"
        />
      ))}
    </Svg>
  );
});

const svgs = new Map<string, string>();

/** An icon for the native components. */
export function svgOf(name: OwnIcon): string;
export function svgOf(name: IconName, accounts?: Account[] | null): string | undefined;
export function svgOf(name: IconName, accounts?: Account[] | null) {
  if (name.startsWith('brand:')) return accounts?.find(({ provider }) => provider === name.slice(6))?.icon;
  let svg = svgs.get(name);
  if (!svg) {
    const paths = icons[name as OwnIcon].map(({ d, fill, stroke, transform }) =>
      `<path d="${d}" transform="${transform}" fill="${fill ? 'currentColor' : 'none'}" stroke="${stroke ? 'currentColor' : 'none'}" stroke-width="${stroke}" stroke-linecap="round" stroke-linejoin="round"/>`);
    svgs.set(name, svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">${paths.join('')}</svg>`);
  }
  return svg;
}

/** The logo of a platform, which the platform brings along. */
export const brandIcon = (provider: string): IconName =>
  provider === HYBRID ? 'list_music' : provider === LOCAL ? 'smartphone' : `brand:${provider}`;

const BrandIcon = memo(function BrandIcon({ provider, size, color }: { provider: string; size: number; color: string }) {
  const svg = useCore('accounts', (accounts) => accounts?.find((account) => account.provider === provider)?.icon);
  return svg ? <SvgXml xml={svg} width={size} height={size} color={color} /> : <View style={{ width: size, height: size }} />;
});
