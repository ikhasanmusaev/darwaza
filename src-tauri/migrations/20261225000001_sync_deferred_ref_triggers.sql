-- Здешняя правка колонки, на которую ждала догоняющая ссылка, отменяет её:
-- человек сам указал значение, и приехавшая позже цель его не затрёт.

CREATE TRIGGER IF NOT EXISTS trg_hosts_group_id_drop_deferred
AFTER UPDATE OF group_id ON hosts
WHEN NEW.group_id IS NOT NULL
BEGIN
    DELETE FROM sync_deferred_refs
     WHERE kind = 'hosts' AND sync_id = NEW.sync_id AND column_name = 'group_id';
END;

CREATE TRIGGER IF NOT EXISTS trg_hosts_identity_id_drop_deferred
AFTER UPDATE OF identity_id ON hosts
WHEN NEW.identity_id IS NOT NULL
BEGIN
    DELETE FROM sync_deferred_refs
     WHERE kind = 'hosts' AND sync_id = NEW.sync_id AND column_name = 'identity_id';
END;

CREATE TRIGGER IF NOT EXISTS trg_hosts_jump_host_id_drop_deferred
AFTER UPDATE OF jump_host_id ON hosts
WHEN NEW.jump_host_id IS NOT NULL
BEGIN
    DELETE FROM sync_deferred_refs
     WHERE kind = 'hosts' AND sync_id = NEW.sync_id AND column_name = 'jump_host_id';
END;

CREATE TRIGGER IF NOT EXISTS trg_groups_parent_id_drop_deferred
AFTER UPDATE OF parent_id ON groups
WHEN NEW.parent_id IS NOT NULL
BEGIN
    DELETE FROM sync_deferred_refs
     WHERE kind = 'groups' AND sync_id = NEW.sync_id AND column_name = 'parent_id';
END;
