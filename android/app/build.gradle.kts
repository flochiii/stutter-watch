import java.util.zip.ZipFile

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.plugin.compose")
}

dependencyLocking {
    lockAllConfigurations()
    lockMode = LockMode.STRICT
}

val toolDependencyHandler = dependencies
val toolConstraintHandler = dependencies.constraints
val toolDependencyConstraints = listOf(
    "com.google.guava:guava:33.7.2-jre",
    "org.apache.commons:commons-lang3:3.18.0",
    "org.apache.httpcomponents:httpclient:4.5.14",
    "org.apache.httpcomponents:httpmime:4.5.14",
    "org.bouncycastle:bcpkix-jdk18on:1.85",
    "org.bouncycastle:bcprov-jdk18on:1.85",
    "org.bouncycastle:bcutil-jdk18on:1.85",
)
configurations.configureEach {
    if (name == "androidApis") {
        resolutionStrategy.deactivateDependencyLocking()
    }
    if (name == "androidLintTool" || name.startsWith("unified-test-platform-")) {
        val toolConfiguration = name
        toolDependencyConstraints.forEach { constraint ->
            toolConstraintHandler.add(toolConfiguration, constraint)
        }
        if (toolConfiguration.startsWith("unified-test-platform-")) {
            toolDependencyHandler.add(
                toolConfiguration,
                toolDependencyHandler.platform("io.netty:netty-bom:4.1.137.Final"),
            )
        }
    }
}

tasks.register("resolveDependencyLocks") {
    group = "verification"
    description = "Resolves every dependency configuration for lock and checksum verification."
    notCompatibleWithConfigurationCache("Resolves the complete project dependency graph")
    doLast {
        configurations.filter { it.isCanBeResolved }.sortedBy { it.name }.forEach { configuration ->
            logger.lifecycle("Resolving ${configuration.name}")
            configuration.incoming.artifactView {
                componentFilter { it is org.gradle.api.artifacts.component.ModuleComponentIdentifier }
            }.files.files
        }
    }
}

val nativeAbis = providers.gradleProperty("androidAbis").orElse("armeabi-v7a,arm64-v8a").get().split(',')
val buildIdentityAssets = layout.buildDirectory.dir("generated/buildIdentity/assets")
val buildIdentity by tasks.registering {
    val repository = rootDir.parentFile
    outputs.dir(buildIdentityAssets)
    outputs.upToDateWhen { false }
    doLast {
        fun git(vararg arguments: String): String {
            val builder = ProcessBuilder((listOf("git") + arguments).toMutableList())
                .directory(repository)
                .redirectErrorStream(true)
            val environment = builder.environment()
            environment.keys.filter { it.startsWith("GIT_CONFIG_") }.forEach(environment::remove)
            val process = builder.start()
            val output = process.inputStream.bufferedReader().use { it.readText() }.trim()
            check(process.waitFor() == 0) { "Cannot read Android build identity from Git (${arguments.first()})" }
            return output
        }
        val commit = git("rev-parse", "HEAD")
        val dirty = git("status", "--porcelain", "--untracked-files=all").isNotEmpty()
        val ref = System.getenv("GITHUB_REF") ?: git("branch", "--show-current").ifBlank { "detached" }
        val identity = groovy.json.JsonOutput.toJson(
            mapOf(
                "schema_version" to 1,
                "application_id" to android.defaultConfig.applicationId,
                "source_commit" to commit,
                "source_ref" to ref,
                "source_dirty" to dirty,
                "version_name" to android.defaultConfig.versionName,
                "version_code" to android.defaultConfig.versionCode,
            ),
        )
        val asset = buildIdentityAssets.get().file("BUILD.json").asFile
        asset.parentFile.mkdirs()
        asset.writeText(groovy.json.JsonOutput.prettyPrint(identity) + "\n", Charsets.UTF_8)
    }
}
android {
    namespace = "io.github.flochiii.stutterwatch"
    compileSdk = 37
    ndkVersion = "28.2.13676358"
    defaultConfig {
        applicationId = "io.github.flochiii.stutterwatch"
        minSdk = 29
        targetSdk = 37
        versionCode = 20
        versionName = "0.6.21"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }
    buildFeatures { compose = true; aidl = true; buildConfig = true }
    compileOptions { sourceCompatibility = JavaVersion.VERSION_17; targetCompatibility = JavaVersion.VERSION_17 }
    flavorDimensions += "architecture"
    productFlavors {
        create("universal") { dimension = "architecture"; ndk { abiFilters += nativeAbis } }
        create("arm64") { dimension = "architecture"; ndk { abiFilters += "arm64-v8a" } }
    }
    signingConfigs {
        create("distribution") {
            val keyPath = System.getenv("ANDROID_SIGNING_STORE")
            if (!keyPath.isNullOrEmpty()) {
                storeFile = file(keyPath)
                storePassword = System.getenv("ANDROID_SIGNING_PASSWORD")
                keyAlias = System.getenv("ANDROID_SIGNING_ALIAS") ?: "stutter-watch"
                keyPassword = System.getenv("ANDROID_SIGNING_KEY_PASSWORD") ?: storePassword
            }
        }
    }
    buildTypes {
        debug { applicationIdSuffix = ".debug" }
        release {
            isMinifyEnabled = false
            if (!System.getenv("ANDROID_SIGNING_STORE").isNullOrEmpty()) signingConfig = signingConfigs.getByName("distribution")
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
    }
    sourceSets.getByName("main") {
        jniLibs.directories.add(layout.buildDirectory.dir("generated/jniLibs").get().asFile.absolutePath)
        assets.directories.add(layout.buildDirectory.dir("generated/assets").get().asFile.absolutePath)
        assets.directories.add(buildIdentityAssets.get().asFile.absolutePath)
        assets.directories.add(layout.buildDirectory.dir("generated/nativeAssets").get().asFile.absolutePath)
        assets.directories.add(layout.buildDirectory.dir("generated/noticeAssets").get().asFile.absolutePath)
        assets.directories.add(layout.buildDirectory.dir("generated/runtimeNotices").get().asFile.absolutePath)
    }
    packaging { resources.excludes += setOf("META-INF/AL2.0", "META-INF/LGPL2.1") }
    packaging { jniLibs.useLegacyPackaging = true }
    packaging { jniLibs.keepDebugSymbols += "**/libperfetto_processor.so" }
    testOptions { unitTests.isReturnDefaultValues = true }
}

val nativeBuild by tasks.registering(Exec::class) {
    inputs.property("androidAbis",nativeAbis.joinToString(","))
    workingDir(rootDir.parentFile)
    commandLine(providers.environmentVariable("PYTHON").orElse("python").get(), "scripts/build-android-native.py", "--abis", nativeAbis.joinToString(","))
    environment("ANDROID_HOME", androidComponents.sdkComponents.sdkDirectory.get().asFile.absolutePath)
    inputs.files(fileTree("../../src"), file("../../Cargo.toml"), file("../../Cargo.lock"), fileTree("../native/src"))
    inputs.files(fileTree("../../crates/core-model/src"), fileTree("../../crates/core-storage/src"))
    inputs.files(file("../../crates/core-model/Cargo.toml"), file("../../crates/core-storage/Cargo.toml"))
    inputs.files(file("../native/Cargo.toml"), file("../../scripts/build-android-native.py"), file("../../scripts/fetch-android-trace-processor.py"))
    inputs.files(file("../../scripts/package-android-notices.py"),file("../../scripts/package-notices.py"),fileTree("../../packaging/licenses"))
    outputs.dir(layout.buildDirectory.dir("generated/jniLibs"))
    outputs.dir(layout.buildDirectory.dir("generated/nativeAssets"))
    outputs.dir(layout.buildDirectory.dir("generated/noticeAssets"))
}
val appAssets by tasks.registering(Copy::class) {
    from("../../locales") { into("locales") }
    from("../../assets/fonts/NotoSans-Regular.ttf") { into("fonts") }
    from("../../assets/fonts/OFL-NotoSans.txt") { into("licenses") }
    from("../../LICENSE")
    from("../../THIRD_PARTY_NOTICES.md")
    into(layout.buildDirectory.dir("generated/assets"))
}
val runtimeNotices by tasks.registering {
    val runtime = configurations.named("universalReleaseRuntimeClasspath")
    val destination = layout.buildDirectory.dir("generated/runtimeNotices/licenses/android")
    inputs.files(runtime)
    inputs.files(fileTree("../../packaging/licenses/android"))
    outputs.dir(destination)
    doLast {
        val output = destination.get().asFile.apply { mkdirs() }
        val components = runtime.get().incoming.resolutionResult.allComponents.mapNotNull { it.id as? org.gradle.api.artifacts.component.ModuleComponentIdentifier }
        val poms = dependencies.createArtifactResolutionQuery().forComponents(components)
            .withArtifacts(org.gradle.maven.MavenModule::class.java,org.gradle.maven.MavenPomArtifact::class.java).execute()
        val inventory = mutableListOf<String>()
        poms.resolvedComponents.forEach { component ->
            component.getArtifacts(org.gradle.maven.MavenPomArtifact::class.java).forEach { artifact ->
                check(artifact is org.gradle.api.artifacts.result.ResolvedArtifactResult) { "Missing dependency license metadata: ${component.id}" }
                val id = component.id as org.gradle.api.artifacts.component.ModuleComponentIdentifier
                artifact.file.copyTo(output.resolve("${id.group}-${id.module}-${id.version}.pom"),overwrite=true)
                inventory.add("${id.group}:${id.module}:${id.version}")
            }
        }
        check(inventory.size == components.size) { "Incomplete Android dependency license metadata" }
        runtime.get().resolvedConfiguration.resolvedArtifacts.forEach { artifact ->
            if(artifact.file.extension in setOf("aar","jar")) ZipFile(artifact.file).use { archive ->
                archive.entries().asSequence().filter { !it.isDirectory && it.name.substringAfterLast('/').lowercase().let { name -> name.startsWith("license") || name.startsWith("notice") || name.startsWith("copyright") } }.forEachIndexed { index,entry ->
                    val name="${artifact.moduleVersion.id.group}-${artifact.name}-${artifact.moduleVersion.id.version}-$index.txt"
                    archive.getInputStream(entry).use { input -> output.resolve(name).outputStream().use { input.copyTo(it) } }
                }
            }
        }
        file("../../packaging/licenses/jni-sys-macros-0.4.1/LICENSE-APACHE").copyTo(output.resolve("Apache-2.0.txt"),overwrite=true)
        file("../../packaging/licenses/android").copyRecursively(output,overwrite=true)
        output.resolve("dependencies.txt").writeText(inventory.sorted().joinToString("\n",postfix="\n"))
    }
}
tasks.named("preBuild") { dependsOn(nativeBuild, appAssets, runtimeNotices, buildIdentity) }

// Windows test-worker class loaders need an ASCII alias when the checkout path is Unicode.
tasks.withType<org.gradle.api.tasks.testing.Test>().configureEach {
    val aliasPath=providers.environmentVariable("STUTTER_BUILD_ROOT").orNull
    if(aliasPath!=null) doFirst {
        val repository=rootProject.projectDir.parentFile
        val alias=File(aliasPath)
        check(alias.isAbsolute && alias.absolutePath.all {it.code<128} && alias.toPath().toRealPath()==repository.toPath().toRealPath()) {"STUTTER_BUILD_ROOT must be an ASCII alias of this checkout"}
        fun mapped(file:File):File=if(file.absolutePath.startsWith(repository.absolutePath+File.separator)) File(alias,file.relativeTo(repository).path) else file
        classpath=files(classpath.files.map(::mapped))
        testClassesDirs=files(testClassesDirs.files.map(::mapped))
        workingDir=File(alias,"android/app")
    }
}

dependencies {
    implementation(platform("androidx.compose:compose-bom:2025.08.01"))
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-tooling-preview")
    debugImplementation("androidx.compose.ui:ui-tooling")
    implementation("androidx.activity:activity-compose:1.10.1")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.9.2")
    implementation("androidx.core:core-ktx:1.16.0")
    implementation("dev.rikka.shizuku:api:13.1.5")
    implementation("dev.rikka.shizuku:provider:13.1.5")
    implementation("com.github.topjohnwu.libsu:core:6.0.0")
    implementation("com.github.topjohnwu.libsu:service:6.0.0")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test.ext:junit:1.2.1")
    androidTestImplementation("androidx.test:runner:1.6.2")
    androidTestImplementation("androidx.test.uiautomator:uiautomator:2.3.0")
}
