import { memo, useMemo } from 'react';
import { View } from 'react-native';
import Svg, { parse, Path, SvgAst, type JsxAST } from 'react-native-svg';
import icons from '../shared/icons.json';
import { useCoreStore } from '../store/coreStore';
import { HYBRID, LOCAL, type Account } from '../types/core';
import { joined } from '../utils/icon';

export type OwnIcon = keyof typeof icons;
export type IconName = OwnIcon | `brand:${string}`;

const drawings = new Map<OwnIcon, (typeof icons)[OwnIcon]>();

function drawingOf(name: OwnIcon) {
  let paths = drawings.get(name);
  if (!paths) {
    paths = joined(icons[name]);
    drawings.set(name, paths);
  }
  return paths;
}

export const Icon = memo(function Icon({ name, size, color }: { name: IconName; size: number; color: string }) {
  if (name.startsWith('brand:')) return <BrandIcon provider={name.slice(6)} size={size} color={color} />;
  return (
    <Svg width={size} height={size} viewBox="0 0 24 24">
      {drawingOf(name as OwnIcon).map((path, at) => (
        <Path
          key={at}
          d={path.d}
          transform={path.transform || undefined}
          fill={path.fill ? color : 'none'}
          stroke={path.stroke ? color : 'none'}
          strokeWidth={path.stroke}
          strokeLinecap="round"
          strokeLinejoin="round"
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
    const paths = icons[name as OwnIcon].map(
      ({ d, fill, stroke, transform }) =>
        `<path d="${d}" transform="${transform}" fill="${fill ? 'currentColor' : 'none'}" stroke="${stroke ? 'currentColor' : 'none'}" stroke-width="${stroke}" stroke-linecap="round" stroke-linejoin="round"/>`,
    );
    svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">${paths.join('')}</svg>`;
    svgs.set(name, svg);
  }
  return svg;
}

/** The logo of a platform, which the platform brings along. */
export const brandIcon = (provider: string): IconName =>
  provider === HYBRID ? 'list_music' : provider === LOCAL ? 'smartphone' : `brand:${provider}`;

const brandAstCache = new Map<string, JsxAST | null>();

function getBrandAst(xml: string): JsxAST | null {
  if (brandAstCache.has(xml)) return brandAstCache.get(xml) ?? null;
  let ast: JsxAST | null = null;
  try {
    ast = parse(xml);
  } catch {
    ast = null;
  }
  brandAstCache.set(xml, ast);
  return ast;
}

const BrandIcon = memo(function BrandIcon({ provider, size, color }: { provider: string; size: number; color: string }) {
  const svg = useCoreStore((s) => s.accounts?.find((account) => account.provider === provider)?.icon);
  return <Logo svg={svg} size={size} color={color} />;
});

/** A logo that is given as SVG text. */
export const Logo = memo(function Logo({ svg, size, color }: { svg: string | undefined; size: number; color: string }) {
  const override = useMemo(() => ({ width: size, height: size, color }), [size, color]);
  const ast = svg ? getBrandAst(svg) : null;
  return ast ? <SvgAst ast={ast} override={override} /> : <View style={{ width: size, height: size }} />;
});
