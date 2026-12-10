/**
 * Type-safe interface dictionary for the ledger desktop app (ADR-017 decision four).
 *
 * `zh.ts` and `en.ts` must both satisfy this shape; a missing key is a
 * compile error rather than a silent fallback.
 */

export type AppLocale = "chinese" | "english";

export interface LanguageOptionCopy {
  /** "跟随系统" / "Follow system" */
  system: string;
  /** "中文" — self-name, shown in the picker */
  chinese: string;
  /** "English" — self-name, shown in the picker */
  english: string;
}

export interface SettingsCopy {
  /** Section header in system settings */
  language: {
    title: string;
    description: string;
    options: LanguageOptionCopy;
  };
  projectsRoot: {
    title: string;
    description: string;
    chooseTitle: string;
    change: string;
    choosing: string;
  };
  /** Panel title bar */
  title: {
    project: string;
    system: string;
  };
  close: string;
  /** Tab labels */
  tabs: {
    project: {
      connections: string;
      context: string;
      capabilities: string;
      grants: string;
    };
    system: {
      general: string;
      endpoints: string;
      capabilities: string;
      environment: string;
      snapshot: string;
      account: string;
    };
  };
  /** Section descriptions and empty states */
  sections: {
    connectionsDescription: string;
    connectionsPlaceholder: string;
    contextDescription: string;
    contextPlaceholder: string;
    projectCapabilitiesDescription: string;
    projectCapabilitiesPlaceholder: string;
    grantsDescription: string;
    grantsPlaceholder: string;
    endpointsDescription: string;
    globalCapabilitiesDescription: string;
    environmentDescription: string;
    environmentPlaceholder: string;
    snapshotDescription: string;
    snapshotPlaceholder: string;
    generalDescription: string;
    generalPlaceholder: string;
    accountDescription: string;
  };
  /** ConnectionsCard detail dict */
  connections: {
    helper: string;
    empty: string;
    labelPlaceholder: string;
    save: string;
    saveAndTest: string;
    saving: string;
    test: string;
    testing: string;
    edit: string;
    delete: string;
    deleting: string;
    addConnection: string;
    addTitle: string;
    editTitle: string;
    editorDescription: string;
    close: string;
    cancel: string;
    typeLabel: string;
    nameLabel: string;
    endpointLabel: string;
    credentialLabel: string;
    saveOutcome: string;
    deleteOutcome: string;
    credentialPlaceholderSuffix: string;
    requiredLabel: string;
    endpointRequired: string;
    credentialRequired: string;
    mcpUrlRequired: string;
    deleteTitle: string;
    deleteDescription: string;
    discardTitle: string;
    discardDescription: string;
    discardConfirm: string;
    transportLabel: string;
    transportDirect: string;
    transportDirectHint: string;
    transportMcp: string;
    transportMcpHint: string;
    mcpUrlPlaceholder: string;
  };
  /** ContextPolicyCard detail dict */
  contextPolicy: {
    sampleSectionTitle: string;
    sampleSectionHint: string;
    privateEndpoints: string;
    privateEndpointsHint: string;
    publicEndpoints: string;
    publicEndpointsHint: string;
    noEndpoints: string;
    fullFileNote: string;
    rowsPerFile: string;
    whitelistColumns: string;
    columnCountSuffix: string;
    removeColumnAria: string;
    columnInputEmpty: string;
    columnInputMore: string;
    columnSeparatorsHint: string;
    budgetSectionTitle: string;
    budgetSectionHint: string;
    tokenBudget: string;
    save: string;
    busySave: string;
    saveOutcome: string;
  };
  /** GrantsCard detail dict */
  grants: {
    empty: string;
    connectionGrantBadge: string;
    allResources: string;
    revoke: string;
    busyRevokeProject: string;
    busyRevokeConnection: string;
  };
  /** ModelEndpointsCard detail dict */
  modelEndpoints: {
    helper: string;
    empty: string;
    labelPlaceholder: string;
    modelPlaceholder: string;
    keySavedHint: string;
    keyPlaceholder: string;
    defaultBadge: string;
    save: string;
    saveAndTest: string;
    saving: string;
    test: string;
    testing: string;
    edit: string;
    delete: string;
    deleting: string;
    addEndpoint: string;
    addTitle: string;
    editTitle: string;
    editorDescription: string;
    close: string;
    cancel: string;
    nameLabel: string;
    baseUrlLabel: string;
    modelLabel: string;
    keyLabel: string;
    saveOutcome: string;
    deleteOutcome: string;
    requiredLabel: string;
    baseUrlInvalid: string;
    deleteTitle: string;
    deleteDescription: string;
    deleteDefaultDescription: string;
    discardTitle: string;
    discardDescription: string;
    discardConfirm: string;
  };
  /** PromptCapabilitiesCard detail dict */
  capabilities: {
    kindCommand: string;
    kindSkill: string;
    scopeProject: string;
    scopeGlobal: string;
    newCommand: string;
    newSkill: string;
    loading: string;
    emptyTitleCommand: string;
    emptyTitleSkill: string;
    emptyDescriptionCommand: string;
    emptyDescriptionSkill: string;
    noDescription: string;
    editCommandTitle: string;
    editSkillTitle: string;
    editorCommandDescription: string;
    editorSkillDescription: string;
    nameLabel: string;
    namePlaceholderCommand: string;
    namePlaceholderSkill: string;
    slugLabel: string;
    slugHint: string;
    descriptionLabel: string;
    descriptionPlaceholder: string;
    contentLabelCommand: string;
    contentLabelSkill: string;
    contentPlaceholderCommand: string;
    contentPlaceholderSkill: string;
    delete: string;
    deleting: string;
    cancel: string;
    save: string;
    saving: string;
    saveOutcomeCommand: string;
    saveOutcomeSkill: string;
    deleteOutcomeCommand: string;
    deleteOutcomeSkill: string;
  };
  /** Account card in the system settings panel */
  account: {
    title: string;
    description: string;
    signedInAs: string;
    signedOut: string;
    scopeLabel: string;
    logout: string;
    busyLogout: string;
  };
}

export interface AppCopy {
  settings: SettingsCopy;
  /** Login gate copy (rendered when the user is not authenticated) */
  login: {
    title: string;
    description: string;
    action: string;
    busy: string;
    waitingForCallback: string;
    callbackFailed: string;
    cancelWaiting: string;
    expiredNotice: string;
  };
  /** App-level busy/notice strings */
  app: {
    loadingSession: string;
    switchingProject: string;
    creatingProject: string;
    removingProject: string;
    savingProjectsRoot: string;
    probingEnvironment: string;
    switchingEngine: string;
    buildingImage: string;
    rerunningTask: string;
    errorNotice: {
      title: string;
      retryableHint: string;
      retry: string;
      dismissAria: string;
    };
  };
  shell: {
    /** aria-label for the left side splitter */
    resizeLeft: string;
    /** aria-label for the right side splitter */
    resizeRight: string;
  };
  restore: {
    title: string;
    refresh: string;
    loading: string;
    empty: string;
    createdAtLabel: string;
    connectionLabel: string;
    taskRunLabel: string;
    restoreButton: string;
    createButton: string;
    restoreRunning: string;
    created: string;
    createdNotice: string;
    connectionRequired: string;
    cardCloseAria: string;
  };
  inspector: {
    /** Empty state for the preview tab */
    noPreview: string;
    loadingPreview: string;
    /** Task panel: description, DAG, run and resource views. */
    taskNoTasks: string;
    taskSelectLabel: string;
    taskViewDescription: string;
    taskViewDag: string;
    taskViewRuns: string;
    taskViewResources: string;
    taskDescriptionLabel: string;
    taskDescriptionEmpty: string;
    taskDescriptionEdit: string;
    taskDescriptionSave: string;
    taskDescriptionSaving: string;
    taskDescriptionCancel: string;
    taskDescriptionArchived: string;
    taskDescriptionConflictTitle: string;
    taskDescriptionConflictHint: string;
    taskDescriptionLatest: string;
    taskDescriptionRetryLatest: string;
    taskDescriptionAdoptLatest: string;
    taskDagConfirmationRequired: string;
    taskDagConfirm: string;
    taskDagConfirming: string;
    taskResourcesNoGraph: string;
    /** DAG panel: controls, node status and progress labels. */
    dagNoGraph: string;
    dagRunsTitle: string;
    dagRunsEmpty: string;
    dagRunsBack: string;
    dagRunsCompare: string;
    dagRunsCompareHint: string;
    dagRunCompareSelect: string;
    dagRunDetail: string;
    dagRunStarted: string;
    dagRunFinished: string;
    dagRunWrittenRows: string;
    dagRunError: string;
    dagRunStatuses: Record<string, string>;
    runComparison: {
      title: string;
      leftRun: string;
      rightRun: string;
      tabsLabel: string;
      loading: string;
      noPairs: string;
      keyLabel: string;
      keyPlaceholder: string;
      compare: string;
      comparing: string;
      failed: string;
      added: string;
      removed: string;
      changed: string;
      unchanged: string;
      leftOnly: string;
      rightOnly: string;
    };
    dagViewDag: string;
    dagViewLineage: string;
    dagViewApprovals: string;
    dagViewReview: string;
    dagRunFull: string;
    dagRunStep: string;
    dagNext: string;
    dagAbort: string;
    dagZoomIn: string;
    dagZoomOut: string;
    dagFitView: string;
    dagNodeCurrent: string;
    dagNodeCompleted: string;
    dagNodeFailed: string;
    dagNodePending: string;
    dagPaused: string;
    dagOutputs: string;
    dagResourcesTitle: string;
    dagResourcesEmpty: string;
    dagResourcesFilteredEmpty: string;
    dagDatasetsTitle: string;
    dagScriptsTitle: string;
    dagConnectionsTitle: string;
    dagRoleInput: string;
    dagRoleOutput: string;
    dagRoleSource: string;
    dagRoleTarget: string;
    dagDatasetPending: string;
    /** Read-only script renderer inside the shared preview tab. */
    script: {
      copy: string;
      copied: string;
      copyFailed: string;
      taskLabel: string;
      nodeLabel: string;
      pathLabel: string;
      loadFailed: string;
      kindLabel: string;
      adhocLabel: string;
      hashLabel: string;
      startedAtLabel: string;
    };
  };
  conversation: {
    /** Right panel tab labels */
    tabs: {
      task: string;
      preview: string;
    };
    /** Settings panel toggle button */
    settingsToggle: string;
    settingsClose: string;
    /** Header status line when engine is not selected */
    engineNotSelected: string;
    /** Header status line when environment not ready */
    environmentNotReady: string;
    /** Header status line when no project selected */
    noProject: string;
    /** Header title when project is selected but no active task */
    noActiveTask: string;
    /** Right panel toggle button */
    toggleRightPanel: string;
    /** Account menu placeholder */
    accountMenu: string;
    account: string;
    systemSettings: string;
    /** Message list: empty state */
    emptySession: string;
    /** Message list: streaming role label */
    streamingRole: string;
    /** Message list: empty assistant content */
    emptyAssistantContent: string;
    /** Approval card */
    approval: {
      needsConfirmation: string;
      reversible: string;
      irreversible: string;
      targetLabel: string;
      impactLabel: string;
      noPermanentAllow: string;
      /** Apply plan constrained-editing section */
      apply: {
        planTitle: string;
        strategyLabel: string;
        strategyAria: string;
        matchKeysLabel: string;
        matchKeysEmpty: string;
        columnMapLabel: string;
        columnMapEmpty: string;
        sourceColumnAria: string;
        targetColumnAria: string;
        addColumnMap: string;
        removeColumnMapAria: string;
        discoveringColumns: string;
        columnsUnavailable: string;
        previewTitle: string;
        previewStale: string;
        previewOk: string;
        previewBlocked: string;
        previewEmpty: string;
        rerun: string;
        rerunAria: string;
        preview: string;
        previewAria: string;
        affectedRowsUnit: string;
        driftSuffix: string;
        insertedLabel: string;
        updatedLabel: string;
        deletedLabel: string;
      };
    };
    /** Project selector */
    projectSelector: {
      noneSelected: string;
      namePlaceholder: string;
      createDescription: string;
      confirm: string;
      cancel: string;
      createNew: string;
      createExample: string;
      emptyList: string;
      removeTitle: string;
      removeDescription: string;
      removeAria: string;
      removeNameLabel: string;
      removeConfirm: string;
      removing: string;
    };
    /** Composer */
    composer: {
      loadedSkills: string;
      removeSkillAria: string;
      capabilitiesListAria: string;
      commandGroup: string;
      skillGroup: string;
      noMatch: string;
      shortcutHint: string;
      placeholder: string;
      importFile: string;
      send: string;
      pendingApprovals: string;
      sourceBuiltin: string;
      sourceProject: string;
      sourceGlobal: string;
      footerHint: string;
      /** Built-in slash command templates */
      builtin: {
        createSkillName: string;
        createSkillDescription: string;
        createSkillContent: string;
        restoreName: string;
        restoreDescription: string;
      };
    };
    /** Tool call result block */
    toolCall: {
      projectGrant: string;
      runOnce: string;
      denied: string;
      rows: string;
      bytesIn: string;
      bytesOut: string;
      truncated: string;
      columns: string;
      exitCode: string;
      exitCodeNone: string;
      timedOut: string;
      artifactCount: string;
      verificationPassed: string;
      verificationFailed: string;
      verificationNotApplicable: string;
      viewContent: string;
    };
    /** Context record panel */
    context: {
      header: string;
      legend: string;
      collapse: string;
      loading: string;
      empty: string;
      filesUnit: string;
      budgetSuffix: string;
      compressed: string;
      trimmed: string;
      rulesVersion: string;
      hashLabel: string;
      columns: string;
      rows: string;
      sampleRows: string;
      sensitive: string;
      tokens: string;
      documentLabel: string;
      pages: string;
      paragraphs: string;
      characters: string;
      tables: string;
      images: string;
    };
    /** Infer dialog */
    infer: {
      hint: string;
      pathPlaceholder: string;
      instructionPlaceholder: string;
      submit: string;
    };
    /** useConversation busy/error status strings */
    busy: {
      loadingSession: string;
      turnFailed: string;
      waitingModel: string;
      waitingApproval: string;
      importDialogTitle: string;
      importFiles: string;
      importOneFile: string;
      referencePrefix: string;
      creatingSession: string;
      loadingDiffResult: string;
      diffFailed: string;
    };
    /** Side panel sections */
    sidebar: {
      sections: {
        tasks: string;
        dataSources: string;
        parquet: string;
        scripts: string;
      };
      newTask: string;
      empty: string;
      scripts: {
        searchPlaceholder: string;
        searchAria: string;
        loading: string;
        empty: string;
        noResults: string;
        declaredGroup: string;
        adhocGroup: string;
        adhocLabel: string;
      };
      parquet: {
        extractionsTitle: string;
        noExtractions: string;
        transformsTitle: string;
        noTransforms: string;
        backupsTitle: string;
        noBackups: string;
        rowsUnit: string;
      };
      /** DataSources sidebar panel */
      dataSources: {
        localFiles: string;
        import: string;
        readingFiles: string;
        noFiles: string;
        importedFilesTitle: string;
        generatedFilesTitle: string;
        noGeneratedFiles: string;
        diffResultsTitle: string;
        noDiffResults: string;
        reference: string;
        referencePrefix: string;
        groupDatabase: string;
        groupStorage: string;
        groupApi: string;
        connect: string;
        noConnections: string;
        rowsSuffix: string;
        statusUntested: string;
        discoverTables: string;
        testConnection: string;
        discovering: string;
        extracted: string;
        extract: string;
        refresh: string;
        test: string;
        refTransform: string;
        refBatch: string;
        refBackup: string;
        refImported: string;
      };
    };
    /** Session list */
    sessionList: {
      loading: string;
      empty: string;
      pinned: string;
      recent: string;
      untitled: string;
      actionsAria: string;
      rename: string;
      unpin: string;
      pin: string;
    };
  };
  connection: {
    /** ConnectionPicker */
    picker: {
      title: string;
      description: string;
      empty: string;
      refresh: string;
    };
    /** CatalogPanel */
    catalog: {
      title: string;
      discover: string;
      discoveredAt: string;
      resourcesUnit: string;
      notLoaded: string;
      clickToDiscover: string;
      noResources: string;
      primaryKey: string;
    };
    /** BatchPanel */
    batch: {
      title: string;
      forResource: string;
      allResources: string;
      allResourcesTitle: string;
      batchesUnit: string;
      extract: string;
      selectResourceFirst: string;
      empty: string;
      columnBatch: string;
      columnStatus: string;
      columnRows: string;
      columnSize: string;
      columnWriteMode: string;
      columnStartedAt: string;
      columnActions: string;
      preview: string;
      delete: string;
    };
  };
  dataset: {
    /** QueryPanel */
    transform: {
      title: string;
      description: string;
      noInputs: string;
      aliasAriaSuffix: string;
      sqlAria: string;
      hint: string;
      run: string;
      succeeded: string;
      failed: string;
      rowsUnit: string;
    };
    /** DiffPanel */
    diff: {
      title: string;
      description: string;
      leftPlaceholder: string;
      rightPlaceholder: string;
      keyPlaceholder: string;
      run: string;
      empty: string;
      columnTime: string;
      columnStatus: string;
      columnChanges: string;
      columnInputs: string;
      columnActions: string;
      result: string;
      delete: string;
      queryLabel: string;
    };
    /** ReviewPanel */
    review: {
      empty: string;
      sectionTitle: string;
      staleBadge: string;
      succeeded: string;
      failed: string;
      countsLabel: {
        pending: string;
        accepted: string;
        rejected: string;
        resolved: string;
      };
      nameLabel: string;
      scriptLabel: string;
      retry: string;
      staleNotice: string;
      staleCurrent: string;
      staleSuffix: string;
      noRows: string;
      loading: string;
      selectAllAria: string;
      selectRowAria: string;
      truncated: string;
      notePlaceholder: string;
      rowsSuffix: string;
      failedNotice: string;
      failedNoticeSuffix: string;
      phaseReview: string;
      phaseResolution: string;
      actionAccept: string;
      actionReject: string;
      actionTakeover: string;
      actionResolve: string;
      actionRevert: string;
      resolveColumnPlaceholder: string;
      resolveValuePlaceholder: string;
    };
  };
  /** useDatasetWorkbench busy/error status strings */
  workbench: {
    busyLoadingConnections: string;
    busyRefreshConnections: string;
    busyTestConnection: string;
    busyExtractResource: string;
    busyRunQuery: string;
    busyRunDiff: string;
    busyPreviewBatch: string;
    busyPreviewDiff: string;
    testOk: string;
    testFailed: string;
    queryFailed: string;
    queryMissingHash: string;
    diffFailed: string;
  };
  run: {
    /** EngineCard */
    engine: {
      title: string;
      description: string;
      refresh: string;
      unavailable: string;
      selected: string;
      noDetail: string;
      use: string;
    };
    /** EnvironmentCard */
    environment: {
      title: string;
      description: string;
      statusPassed: string;
      statusFailed: string;
      statusNotSelfChecked: string;
      statusNotBuilt: string;
      actionBuildAndCheck: string;
      actionRecheck: string;
      actionRunCheck: string;
      imageNotBuilt: string;
      imageDigestPrefix: string;
      preparing: string;
      rebuildingNote: string;
      firstBuildNote: string;
    };
    /** SnapshotUsageCard */
    snapshot: {
      loading: string;
      noProject: string;
      countLabel: string;
      countUnit: string;
      sizeLabel: string;
      warning: string;
    };
    /** TasksCard */
    tasks: {
      empty: string;
      savedCount: string;
      requiresReview: string;
      auto: string;
      rerun: string;
      deleteAria: string;
      statusExploring: string;
      statusDeliverable: string;
      statusArchived: string;
      openSession: string;
      archive: string;
      moreActions: string;
      pinned: string;
      tasks: string;
      pin: string;
      unpin: string;
    };
    /** TaskApprovalPanel (deliverable write-back approval) */
    taskApproval: {
      title: string;
      awaiting: string;
      noPreview: string;
      targetTable: string;
      strategy: string;
      affectedRows: string;
      writtenRows: string;
      sinkError: string;
      approve: string;
      retry: string;
      statusAwaiting: string;
      statusApproved: string;
      statusRunning: string;
      statusCompleted: string;
      statusFailed: string;
      statusCancelled: string;
      rePreview: string;
      execute: string;
      cancel: string;
    };
    /** In-flow TaskCreateCard (new-session guided create) */
    taskCreate: {
      title: string;
      goalLabel: string;
      goalPlaceholder: string;
      templateExecute: string;
      templateExecuteDescription: string;
      templateRestore: string;
      templateRestoreDescription: string;
      backupPickerHint: string;
      backupRequired: string;
      connectionRequired: string;
      submit: string;
      creating: string;
      success: string;
      missingGoal: string;
    };
    /** TraceCard */
    trace: {
      title: string;
      description: string;
      emptyLoading: string;
      emptyRecords: string;
      badgeTransform: string;
      badgeArtifact: string;
      truncatedTransform: string;
      allEdges: string;
      truncatedEdges: string;
      declaredArtifact: string;
      statusFailed: string;
      statusSucceeded: string;
      rowCountUnit: string;
      rowCountFallback: string;
      stageInputs: string;
      stageOutputs: string;
      stageReview: string;
      inputsNone: string;
      outputsNone: string;
      reviewFailed: string;
      reviewNoReview: string;
      reviewCounts: string;
    };
    /** ArtifactPreviewPanel */
    preview: {
      truncated: string;
      noTable: string;
      binary: string;
    };
    /** StreamBlock */
    stream: {
      emptyOutput: string;
      tooLarge: string;
    };
    /** RunDetail */
    detail: {
      restoredNotice: string;
      backToList: string;
      statusTimedOut: string;
      statusRunning: string;
      statusExitCode: string;
      statusExitUnit: string;
      badgeTaskRerun: string;
      sectionExec: string;
      sectionExecCommand: string;
      sectionExecDuration: string;
      sectionExecDurationUnit: string;
      sectionExecWorkingDir: string;
      sectionExecEngine: string;
      sectionExecNetwork: string;
      sectionExecLimits: string;
      sectionExecImage: string;
      sectionExecArtifactHash: string;
      sectionVerify: string;
      verifyNoChecklist: string;
      verifyNotApplicable: string;
      verifyNotApplicableReason: string;
      verifyPassed: string;
      verifyFailed: string;
      verifyRulesSummary: string;
      verifyRulesUnit: string;
      verifyDurationUnit: string;
      sectionDeps: string;
      depsType: string;
      depsCache: string;
      depsManifest: string;
      depsLockfile: string;
      depsPlatform: string;
      depsDuration: string;
      depsLockHash: string;
      depsPackageSource: string;
      depsLockLog: string;
      depsInstallLog: string;
      depsNone: string;
      sectionArtifacts: string;
      sectionArtifactsUnit: string;
      artifactsNone: string;
      preview: string;
      sectionSnapshot: string;
      snapshotGranularity: string;
      snapshotFileCount: string;
      snapshotSize: string;
      snapshotPath: string;
      restoreWarning: string;
      restoreConfirming: string;
      restoreConfirm: string;
      restoreCancel: string;
      restoreAction: string;
      snapshotNone: string;
      sectionOutput: string;
      streamEmpty: string;
      streamTooLarge: string;
    };
  };
  /**
   * Enum-to-label tables previously hardcoded in `@/lib/labels`. Keyed by the
   * canonical backend value so the caller does not need to branch on locale.
   */
  labels: {
    steps: Record<string, string>;
    networkEnabled: string;
    networkDisabled: string;
    changeCreated: string;
    changeModified: string;
    cacheHit: string;
    cacheMiss: string;
    limitSummary: { memory: string; cpu: string; time: string };
    tools: Record<string, string>;
    toolStatus: Record<"pendingApproval" | "running" | "succeeded" | "failed" | "denied", string>;
    role: Record<"system" | "user" | "assistant" | "tool", string>;
    action: Record<"allowOnce" | "allowProject" | "deny", string>;
    policyActionRead: string;
    policyActionWrite: string;
    toolCategory: Record<"inboundRead" | "outboundDataTransfer" | "localRead" | "localWrite" | "execute", string>;
    resourceKind: Record<"table" | "objectPrefix" | "httpResource" | "mcpAction", string>;
    writeMode: Record<"replace" | "append", string>;
    extractionStatus: Record<"committed" | "failed", string>;
    diffStatus: Record<"succeeded" | "failed", string>;
    reviewState: Record<"pending" | "accepted" | "rejected", string>;
    resolutionState: Record<"pending" | "resolved", string>;
    tableRefTransformResult: string;
    tableRefBackup: string;
    checkStatus: Record<"passed" | "failed" | "error", string>;
    traceEdge: Record<"consumed" | "produced" | "triggered" | "changed", string>;
  };
}
