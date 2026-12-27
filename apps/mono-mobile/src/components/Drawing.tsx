import Svg, { Path } from 'react-native-svg';
import icons from '../shared/icons.json';
import { joined } from '../utils/icon';
import type { OwnIcon } from './Icon';

const drawings = new Map<OwnIcon, (typeof icons)[OwnIcon]>();

function drawingOf(name: OwnIcon) {
  let paths = drawings.get(name);
  if (!paths) {
    paths = joined(icons[name]);
    drawings.set(name, paths);
  }
  return paths;
}

/** One of Mono's own icons; on iOS it is the SF Symbol of the same meaning. */
export function Drawing({ name, size, color }: { name: OwnIcon; size: number; color: string }) {
  return (
    <Svg width={size} height={size} viewBox="0 0 24 24">
      {drawingOf(name).map((path, at) => (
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
}
