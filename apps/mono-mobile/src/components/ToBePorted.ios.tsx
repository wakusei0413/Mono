import { StyleSheet, Text, View, type StyleProp, type ViewStyle } from 'react-native';

/**
 * Stands where Android has a native part that iOS doesn't have yet, and names the file that draws
 * it there: whatever wears this frame cannot be shared as it is.
 */
export function ToBePorted({ file, style }: { file: string; style?: StyleProp<ViewStyle> }) {
  return (
    <View pointerEvents="none" style={[styles.frame, style]}>
      <Text style={styles.name}>{file}</Text>
    </View>
  );
}

const styles = StyleSheet.create({
  frame: { borderWidth: 1, borderStyle: 'dashed', borderColor: '#ff9f0a', borderRadius: 8, alignItems: 'center', justifyContent: 'center' },
  name: { color: '#ff9f0a', backgroundColor: '#00000099', fontSize: 11, paddingHorizontal: 6, paddingVertical: 2, borderRadius: 4, overflow: 'hidden' },
});
