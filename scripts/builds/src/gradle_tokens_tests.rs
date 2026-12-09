use super::*;
use crate::testing::Scratch;

#[test]
fn install_writes_the_script_to_gradles_init_folder_and_replaces_an_older_copy() {
    let scratch = Scratch::new("gradle-tokens");
    install(&scratch.dir).unwrap();
    let file = path(&scratch.dir);
    assert_eq!(
        file,
        scratch
            .dir
            .join(".gradle/init.d/builds-tokens.init.gradle.kts")
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), SCRIPT);
    std::fs::write(&file, "old").unwrap();
    install(&scratch.dir).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), SCRIPT);
}

#[test]
fn the_script_takes_tokens_only_from_the_jobs_pipe_and_skips_tasks_that_do_no_work() {
    assert!(SCRIPT.contains("providers.environmentVariable(\"BUILDS_TOKENS\")"));
    assert!(SCRIPT.contains("providers.environmentVariable(\"BUILDS_TOKEN_LENDER\")"));
    assert!(!SCRIPT.contains("System.getenv"));
    assert!(SCRIPT.contains("if (ownActions == 0) return"));
}

/// A task's tokens are one request of a `builds token` that holds them until
/// its input closes, so a killed daemon keeps none; the script reads and
/// writes no FIFO itself.
#[test]
fn a_tasks_tokens_are_one_request_of_a_builds_token_that_ends_with_the_daemon() {
    assert!(SCRIPT.contains(
        "builds, \"token\", \"--count\", count.toString(), \"--\",\n            \"sh\", \"-c\", \"echo held; exec cat >/dev/null\","
    ));
    assert!(SCRIPT.contains("holder.outputStream.close()"));
    assert!(!SCRIPT.contains("FileInputStream"));
    assert!(!SCRIPT.contains("FileOutputStream"));
}

#[test]
fn a_kotlin_compile_takes_as_many_tokens_as_the_processors_its_daemon_sees() {
    assert!(SCRIPT.contains("const val KOTLIN_THREADS = 4"));
    assert!(SCRIPT.contains("-XX:ActiveProcessorCount=${Pool.KOTLIN_THREADS}"));
    assert!(SCRIPT.contains("org.jetbrains.kotlin.gradle.tasks.KotlinCompile"));
}

#[test]
fn androids_dex_and_resource_tasks_take_tokens_for_their_threads_and_none_takes_over_half_the_workers()
 {
    assert!(SCRIPT.contains(
        "\"com.android.build.gradle.internal.tasks.DexArchiveBuilderTask\") -> buckets(task)"
    ));
    assert!(SCRIPT.contains(
        "\"com.android.build.gradle.internal.tasks.DexMergingTask\") -> DEX_MERGE_THREADS"
    ));
    assert!(
        SCRIPT.contains(
            "\"com.android.build.gradle.tasks.MergeResources\") -> RESOURCE_MERGE_THREADS"
        )
    );
    assert!(SCRIPT.contains("threads.coerceIn(1, maxOf(1, workers / 2))"));
    assert!(SCRIPT.contains("Pool.tokensFor(t, workers)"));
}
