package com.longbridge.nsh;

import java.io.DataInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

/**
 * Verifies that {@link Decor}, {@link Box}, and {@link ImageBox} allocate native-backed {@code android.graphics.Path}
 * (and unneeded {@code Paint} / {@code Matrix}) objects lazily rather than eagerly in constructors or per-draw hot
 * paths. Plain JDK, no Android runtime needed:
 *
 * <pre>
 * javac --release 17 -classpath $ANDROID_HOME/platforms/android-35/android.jar -d target/java-tests \
 *   $(find crates/nsh-platform-android/java crates/nsh-platform-android/tests/java -name '*.java')
 * java -cp target/java-tests com.longbridge.nsh.LazyPathsTest
 * </pre>
 */
public final class LazyPathsTest {
    private static final String PATH = "android/graphics/Path";
    private static final String PAINT = "android/graphics/Paint";
    private static final String MATRIX = "android/graphics/Matrix";

    public static void main(String[] args) throws Exception {
        ClassBytecode decor = ClassBytecode.load("/com/longbridge/nsh/Decor.class");
        ClassBytecode box = ClassBytecode.load("/com/longbridge/nsh/Box.class");
        ClassBytecode imageBox = ClassBytecode.load("/com/longbridge/nsh/ImageBox.class");

        // Constructors must not eagerly allocate native SkPath (or unneeded Paint / Matrix) instances.
        assertNoAllocations("Decor.<init>", decor.allocationsIn("<init>"), PATH, PAINT, MATRIX);
        assertNoAllocations("Box.<init>", box.allocationsIn("<init>"), PATH, PAINT);
        assertNoAllocations("ImageBox.<init>", imageBox.allocationsIn("<init>"), PATH);

        // Hot draw / outline paths must reuse lazy fields rather than allocating a fresh Path each call.
        assertNoAllocations("Decor.castShadow", decor.allocationsIn("castShadow"), PATH);
        boolean foundGetOutline = false;
        for (int n = 1; n <= 16; n++) {
            ClassBytecode inner = ClassBytecode.tryLoad("/com/longbridge/nsh/Decor$" + n + ".class");
            if (inner == null) break;
            if (inner.hasMethod("getOutline")) {
                foundGetOutline = true;
                assertNoAllocations("Decor$" + n + ".getOutline", inner.allocationsIn("getOutline"), PATH);
            }
        }
        check("found Decor ViewOutlineProvider.getOutline", foundGetOutline);

        // Positive controls: confirm the bytecode scanner detects `new Path` in the lazy helpers.
        check("Decor.path() lazily allocates Path", decor.allocationsIn("path").contains(PATH));
        check("Decor.shadowHole() lazily allocates Path", decor.allocationsIn("shadowHole").contains(PATH));
        check("Decor.outlineProviderPath() lazily allocates Path",
                decor.allocationsIn("outlineProviderPath").contains(PATH));
        check("Box.clipPath() lazily allocates Path", box.allocationsIn("clipPath").contains(PATH));
        check("Box.shaderPath() lazily allocates Path", box.allocationsIn("shaderPath").contains(PATH));
        check("Box.outside() lazily allocates Path", box.allocationsIn("outside").contains(PATH));
        check("ImageBox.path() lazily allocates Path", imageBox.allocationsIn("path").contains(PATH));

        System.out.println("LazyPathsTest: all passed");
    }

    private static void assertNoAllocations(String where, List<String> allocated, String... forbidden) {
        for (String cls : forbidden) {
            if (allocated.contains(cls)) {
                throw new AssertionError(where + " must not allocate " + cls + " (allocated: " + allocated + ")");
            }
        }
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }

    /** Minimal JVMS class-file parser for checking `new <Class>` instructions per method. */
    private static final class ClassBytecode {
        private final Map<String, List<String>> methodAllocations;

        private ClassBytecode(Map<String, List<String>> methodAllocations) {
            this.methodAllocations = methodAllocations;
        }

        static ClassBytecode load(String resource) throws IOException {
            ClassBytecode loaded = tryLoad(resource);
            if (loaded == null) throw new AssertionError("missing class resource: " + resource);
            return loaded;
        }

        static ClassBytecode tryLoad(String resource) throws IOException {
            try (InputStream stream = LazyPathsTest.class.getResourceAsStream(resource)) {
                if (stream == null) return null;
                return parse(new DataInputStream(stream));
            }
        }

        boolean hasMethod(String name) {
            return methodAllocations.containsKey(name);
        }

        List<String> allocationsIn(String methodName) {
            List<String> list = methodAllocations.get(methodName);
            if (list == null) throw new AssertionError("method not found: " + methodName);
            return list;
        }

        private static ClassBytecode parse(DataInputStream in) throws IOException {
            int magic = in.readInt();
            if (magic != 0xCAFEBABE) throw new IOException("bad class magic");
            in.readUnsignedShort(); // minor
            in.readUnsignedShort(); // major

            int cpCount = in.readUnsignedShort();
            String[] utf8 = new String[cpCount];
            int[] classNameIndex = new int[cpCount];
            for (int i = 1; i < cpCount; i++) {
                int tag = in.readUnsignedByte();
                switch (tag) {
                    case 1: // Utf8
                        utf8[i] = in.readUTF();
                        break;
                    case 3: // Integer
                    case 4: // Float
                    case 9: // Fieldref
                    case 10: // Methodref
                    case 11: // InterfaceMethodref
                    case 12: // NameAndType
                    case 17: // Dynamic
                    case 18: // InvokeDynamic
                        skip(in, 4);
                        break;
                    case 5: // Long
                    case 6: // Double
                        skip(in, 8);
                        i++;
                        break;
                    case 7: // Class
                        classNameIndex[i] = in.readUnsignedShort();
                        break;
                    case 8: // String
                    case 16: // MethodType
                    case 19: // Module
                    case 20: // Package
                        skip(in, 2);
                        break;
                    case 15: // MethodHandle
                        skip(in, 3);
                        break;
                    default:
                        throw new IOException("unknown constant pool tag: " + tag);
                }
            }

            skip(in, 6); // access_flags, this_class, super_class
            int interfacesCount = in.readUnsignedShort();
            skip(in, interfacesCount * 2);

            int fieldsCount = in.readUnsignedShort();
            for (int i = 0; i < fieldsCount; i++) {
                skip(in, 6); // access, name, descriptor
                skipAttributes(in);
            }

            Map<String, List<String>> allocations = new HashMap<>();
            int methodsCount = in.readUnsignedShort();
            for (int i = 0; i < methodsCount; i++) {
                in.readUnsignedShort(); // access
                String name = utf8[in.readUnsignedShort()];
                in.readUnsignedShort(); // descriptor
                List<String> methodAllocs = allocations.computeIfAbsent(name, k -> new ArrayList<>());
                int attrs = in.readUnsignedShort();
                for (int a = 0; a < attrs; a++) {
                    String attrName = utf8[in.readUnsignedShort()];
                    int attrLen = in.readInt();
                    if ("Code".equals(attrName)) {
                        byte[] attr = new byte[attrLen];
                        in.readFully(attr);
                        scanCodeAttribute(attr, utf8, classNameIndex, methodAllocs);
                    } else {
                        skip(in, attrLen);
                    }
                }
            }
            return new ClassBytecode(allocations);
        }

        private static void skipAttributes(DataInputStream in) throws IOException {
            int attrs = in.readUnsignedShort();
            for (int i = 0; i < attrs; i++) {
                skip(in, 2);
                skip(in, in.readInt());
            }
        }

        private static void skip(DataInputStream in, int bytes) throws IOException {
            int remaining = bytes;
            while (remaining > 0) {
                int skipped = in.skipBytes(remaining);
                if (skipped <= 0) throw new IOException("unexpected EOF");
                remaining -= skipped;
            }
        }

        private static void scanCodeAttribute(byte[] attr, String[] utf8, int[] classNameIndex, List<String> out) {
            int codeLen = ((attr[4] & 0xff) << 24) | ((attr[5] & 0xff) << 16)
                    | ((attr[6] & 0xff) << 8) | (attr[7] & 0xff);
            int base = 8;
            int pc = 0;
            while (pc < codeLen) {
                int op = attr[base + pc] & 0xff;
                if (op == 0xBB) { // new
                    int cpIndex = ((attr[base + pc + 1] & 0xff) << 8) | (attr[base + pc + 2] & 0xff);
                    int nameIdx = classNameIndex[cpIndex];
                    if (nameIdx > 0 && utf8[nameIdx] != null) out.add(utf8[nameIdx]);
                }
                pc += instructionLength(attr, base, pc, op);
            }
        }

        private static int instructionLength(byte[] attr, int base, int pc, int op) {
            if (op == 0xAA) { // tableswitch
                int pad = (4 - ((pc + 1) & 3)) & 3;
                int pos = base + pc + 1 + pad;
                int low = readInt(attr, pos + 4);
                int high = readInt(attr, pos + 8);
                return 1 + pad + 12 + (high - low + 1) * 4;
            }
            if (op == 0xAB) { // lookupswitch
                int pad = (4 - ((pc + 1) & 3)) & 3;
                int pos = base + pc + 1 + pad;
                int npairs = readInt(attr, pos + 4);
                return 1 + pad + 8 + npairs * 8;
            }
            if (op == 0xC4) { // wide
                int next = attr[base + pc + 1] & 0xff;
                return next == 0x84 ? 6 : 4;
            }
            return OPCODE_LENGTH[op];
        }

        private static int readInt(byte[] b, int off) {
            return ((b[off] & 0xff) << 24) | ((b[off + 1] & 0xff) << 16)
                    | ((b[off + 2] & 0xff) << 8) | (b[off + 3] & 0xff);
        }

        private static final int[] OPCODE_LENGTH = buildOpcodeLengths();

        private static int[] buildOpcodeLengths() {
            int[] len = new int[256];
            java.util.Arrays.fill(len, 1);
            // 2-byte instructions
            for (int op : new int[] {
                0x10, 0x12, 0x15, 0x16, 0x17, 0x18, 0x19,
                0x36, 0x37, 0x38, 0x39, 0x3A, 0xA9, 0xBC
            }) len[op] = 2;
            // 3-byte instructions
            for (int op : new int[] {
                0x11, 0x13, 0x14, 0x84,
                0x99, 0x9A, 0x9B, 0x9C, 0x9D, 0x9E, 0x9F, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8,
                0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xBB, 0xBD, 0xC0, 0xC1, 0xC6, 0xC7
            }) len[op] = 3;
            // 4-byte instructions
            len[0xC5] = 4; // multianewarray
            // 5-byte instructions
            for (int op : new int[] {0xB9, 0xBA, 0xC8, 0xC9}) len[op] = 5;
            return len;
        }
    }
}
