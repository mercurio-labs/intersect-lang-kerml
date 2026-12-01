// Independent verification oracle. Production does not depend on Java.
import com.google.gson.GsonBuilder;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.IdentityHashMap;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import org.eclipse.emf.common.util.Enumerator;
import org.eclipse.emf.common.util.URI;
import org.eclipse.emf.ecore.EObject;
import org.eclipse.emf.ecore.EStructuralFeature;
import org.eclipse.emf.ecore.resource.Resource;
import org.eclipse.emf.ecore.util.EcoreUtil;
import org.eclipse.xtext.CrossReference;
import org.eclipse.xtext.linking.lazy.LazyLinkingResource;
import org.eclipse.xtext.nodemodel.util.NodeModelUtils;
import org.eclipse.xtext.resource.IResourceServiceProvider;
import org.eclipse.xtext.resource.XtextResourceSet;
import org.eclipse.xtext.util.CancelIndicator;
import org.eclipse.xtext.validation.CheckMode;

public final class PilotReferenceOracle {
    static String libraryName(Path root, Path path) {
        return "sysml.library/" + root.relativize(path).toString().replace(java.io.File.separatorChar, '/');
    }

    record Occurrence(String owner, String feature, String spelling, String sourceText,
                      int start, int end, Integer index, String fragment) {}

    record Reference(String owner, String feature, String spelling, String sourceText,
                     int start, int end, Integer index, String targetPath, String targetClass,
                     boolean external) {}

    record Observation(String file, boolean accepted, List<Reference> references,
                       List<String> errors) {}

    record ValidationIssue(String severity, String code, String message) {}

    record TargetAddress(String resource, String path, String kind) {}

    static final class TargetAddresses {
        private final Path libraryRoot;
        private final Map<Resource, Map<EObject, String>> paths;
        final List<TargetAddress> values = new ArrayList<>();

        TargetAddresses(Path libraryRoot, Map<Resource, Map<EObject, String>> paths) {
            this.libraryRoot = libraryRoot.toAbsolutePath().normalize();
            this.paths = paths;
        }

        void add(EObject target, Resource source, String localPath) {
            if (target == null || target.eResource() == null) {
                values.add(null);
                return;
            }
            Resource resource = target.eResource();
            String file = resource.getURI().toFileString();
            if (file == null) {
                values.add(null);
                return;
            }
            Path path = Path.of(file).toAbsolutePath().normalize();
            boolean local = resource == source;
            if (!local && !path.startsWith(libraryRoot)) {
                values.add(null);
                return;
            }
            String name = path.startsWith(libraryRoot) ? libraryName(libraryRoot, path)
                : path.getFileName().toString();
            String address = local ? localPath : paths.computeIfAbsent(resource, key -> {
                var index = new IdentityHashMap<EObject, String>();
                EcoreUtil.resolveAll(key);
                if (key instanceof LazyLinkingResource linked && linked.getParseResult() != null
                    && linked.getParseResult().getRootASTElement() != null) {
                    collectPaths(linked.getParseResult().getRootASTElement(), "$", index, new ArrayList<>());
                }
                return index;
            }).get(target);
            values.add(address == null ? null : new TargetAddress(name, address, target.eClass().getName()));
        }
    }

    record ObjectValues(String path, String kind, Map<String, Object> attributes,
                        List<String> setAttributes) {}

    static void collectPaths(EObject object, String path, Map<EObject, String> paths,
                             List<EObject> ordered) {
        paths.put(object, path);
        ordered.add(object);
        for (String field : List.of("ownedRelationship", "ownedRelatedElement")) {
            EStructuralFeature feature = object.eClass().getEStructuralFeature(field);
            if (feature == null || !(object.eGet(feature, false) instanceof List<?> children)) {
                continue;
            }
            for (int i = 0; i < children.size(); i++) {
                collectPaths((EObject) children.get(i), path + "/" + field + "/" + i, paths, ordered);
            }
        }
    }

    static List<Reference> references(LazyLinkingResource resource, String source,
                                      Map<EObject, String> paths, List<EObject> ordered,
                                      TargetAddresses addresses) {
        // Pilot getters may already have resolved a proxy or expose it through derived
        // associations. Use the authored cross-reference nodes to collect each occurrence.
        var occurrences = new ArrayList<Occurrence>();
        for (EObject owner : ordered) {
            for (var feature : owner.eClass().getEAllReferences()) {
                if (feature.isContainment() || feature.isContainer()) {
                    continue;
                }
                int index = 0;
                for (var node : NodeModelUtils.findNodesForFeature(owner, feature)) {
                    if (!(node.getGrammarElement() instanceof CrossReference)) {
                        continue;
                    }
                    String spelling = resource.getLinkingHelper().getCrossRefNodeAsString(node, true);
                    String fragment = resource.getEncoder().encode(owner, feature, node);
                    occurrences.add(new Occurrence(paths.get(owner), feature.getName(), spelling,
                        source.substring(node.getOffset(), node.getEndOffset()),
                        node.getOffset(), node.getEndOffset(),
                        feature.isMany() ? index++ : null, fragment));
                }
            }
        }

        var references = new ArrayList<Reference>();
        for (Occurrence occurrence : occurrences) {
            EObject target = resource.getEObject(occurrence.fragment());
            String targetPath = paths.get(target);
            if (addresses != null) addresses.add(target, resource, targetPath);
            references.add(new Reference(occurrence.owner(), occurrence.feature(), occurrence.spelling(),
                occurrence.sourceText(), occurrence.start(), occurrence.end(), occurrence.index(),
                targetPath, target == null ? null : target.eClass().getName(),
                target != null && targetPath == null));
        }
        return references;
    }

    static Object scalar(Object value) {
        if (value instanceof List<?> list) return list.stream().map(PilotReferenceOracle::scalar).toList();
        if (value instanceof Enumerator enumerator) return enumerator.getLiteral();
        if (value instanceof Double number && !Double.isFinite(number)) return number.toString();
        if (value instanceof Float number && !Float.isFinite(number)) return number.toString();
        if (value == null || value instanceof String || value instanceof Boolean || value instanceof Number) {
            return value;
        }
        throw new IllegalArgumentException("Unexpected Java attribute type: " + value.getClass());
    }

    static ObjectValues values(EObject object, String path) {
        var attributes = new TreeMap<String, Object>();
        var setAttributes = new ArrayList<String>();
        for (var feature : object.eClass().getEAllAttributes()) {
            if (feature.isDerived() || feature.isTransient() || feature.isVolatile()
                || feature.getName().equals("elementId")) {
                continue;
            }
            attributes.put(feature.getName(), scalar(object.eGet(feature, false)));
            if (object.eIsSet(feature)) setAttributes.add(feature.getName());
        }
        setAttributes.sort(String::compareTo);
        return new ObjectValues(path, object.eClass().getName(), attributes, setAttributes);
    }

    public static void main(String[] args) throws Exception {
        boolean includeConstruction = false;
        boolean resolve = false;
        boolean validate = false;
        boolean includeTargetAddresses = false;
        Path libraryDirectory = null;
        String usage = "Usage: PilotReferenceOracle <input directory> "
            + "[--construction] [--resolve] [--validate] [--library <directory>] [--target-addresses]";
        if (args.length == 0) throw new IllegalArgumentException(usage);
        for (int index = 1; index < args.length; index++) {
            switch (args[index]) {
                case "--construction" -> includeConstruction = true;
                case "--resolve" -> resolve = true;
                case "--validate" -> {
                    validate = true;
                    resolve = true;
                }
                case "--target-addresses" -> includeTargetAddresses = true;
                case "--library" -> {
                    if (++index == args.length) throw new IllegalArgumentException(usage);
                    libraryDirectory = Path.of(args[index]);
                    resolve = true;
                }
                default -> throw new IllegalArgumentException(usage);
            }
        }
        if (includeTargetAddresses && libraryDirectory == null) throw new IllegalArgumentException(usage);
        var injector = PilotOracle.setup();
        var gson = new GsonBuilder().serializeNulls().create();
        Path input = Path.of(args[0]).toAbsolutePath().normalize();
        if (libraryDirectory != null) libraryDirectory = libraryDirectory.toAbsolutePath().normalize();
        boolean libraryContents = includeTargetAddresses && Files.isSameFile(input, libraryDirectory);
        if (libraryContents) input = libraryDirectory;
        List<Path> files;
        try (var directory = libraryContents ? Files.walk(input) : Files.list(input)) {
            files = directory.filter(Files::isRegularFile)
                .filter(path -> path.toString().endsWith(".sysml") || path.toString().endsWith(".kerml"))
                .sorted().toList();
        }
        var librarySet = libraryDirectory == null ? null : injector.getInstance(XtextResourceSet.class);
        if (librarySet != null) {
            try (var directory = Files.walk(libraryDirectory)) {
                var sources = directory.filter(Files::isRegularFile)
                    .filter(path -> path.toString().endsWith(".sysml") || path.toString().endsWith(".kerml"))
                    .sorted().toList();
                for (Path path : sources) {
                    librarySet.getResource(URI.createFileURI(path.toAbsolutePath().toString()), true);
                }
            }
        }
        var library = librarySet == null ? List.of() : List.copyOf(librarySet.getResources());
        var libraryPaths = new IdentityHashMap<Resource, Map<EObject, String>>();
        for (Path file : files) {
            var set = librarySet == null ? injector.getInstance(XtextResourceSet.class) : librarySet;
            try {
                var uri = URI.createFileURI(file.toAbsolutePath().toString());
                var resource = (LazyLinkingResource) set.getResource(uri, true);
                var parse = resource.getParseResult();
                boolean accepted = parse != null && !parse.hasSyntaxErrors();
                if (resolve && accepted) EcoreUtil.resolveAll(resource);
                List<ValidationIssue> validationIssues = List.of();
                if (validate && accepted) {
                    var services = IResourceServiceProvider.Registry.INSTANCE.getResourceServiceProvider(uri);
                    validationIssues = services.getResourceValidator()
                        .validate(resource, CheckMode.ALL, CancelIndicator.NullImpl).stream()
                        .map(issue -> new ValidationIssue(issue.getSeverity().toString(),
                            issue.getCode(), issue.getMessage())).toList();
                }
                var paths = new IdentityHashMap<EObject, String>();
                var ordered = new ArrayList<EObject>();
                if (accepted && parse.getRootASTElement() != null) {
                    collectPaths(parse.getRootASTElement(), "$", paths, ordered);
                }
                var construction = includeConstruction
                    ? ordered.stream().map(object -> values(object, paths.get(object))).toList()
                    : List.<ObjectValues>of();
                var addresses = includeTargetAddresses ? new TargetAddresses(libraryDirectory, libraryPaths) : null;
                var references = references(resource, Files.readString(file), paths, ordered, addresses);
                var errors = resource.getErrors().stream().map(error -> error.getMessage()).toList();
                String fileName = libraryContents ? libraryName(input, file) : file.getFileName().toString();
                var observation = gson.toJsonTree(
                    new Observation(fileName, accepted, references, errors)).getAsJsonObject();
                if (validate) observation.add("validationIssues", gson.toJsonTree(validationIssues));
                if (addresses != null) observation.add("referenceTargets", gson.toJsonTree(addresses.values));
                if (includeConstruction) {
                    observation.add("construction", gson.toJsonTree(construction));
                    var rawPaths = new IdentityHashMap<EObject, String>();
                    var rawOrder = new ArrayList<EObject>();
                    try (var reader = Files.newBufferedReader(file)) {
                        var parsed = resource.getParser().parse(reader);
                        if (!parsed.hasSyntaxErrors() && parsed.getRootASTElement() != null) {
                            collectPaths(parsed.getRootASTElement(), "$", rawPaths, rawOrder);
                        }
                    }
                    observation.add("parserConstruction", gson.toJsonTree(
                        rawOrder.stream().map(object -> values(object, rawPaths.get(object))).toList()));
                }
                System.out.println(gson.toJson(observation));
            } finally {
                for (var resource : List.copyOf(set.getResources())) {
                    if (!library.contains(resource)) {
                        resource.unload();
                        set.getResources().remove(resource);
                    }
                }
            }
        }
    }
}
