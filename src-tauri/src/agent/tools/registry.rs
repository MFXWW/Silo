use std::collections::HashMap;

/// 电脑操作工具注册表（本轮为空）。
///
/// 后续实现屏幕读取、鼠标点击、键盘输入、窗口/文件操作时，在 tools/ 下新增模块并注册即可；
/// 引擎与界面已经能渲染步骤与审批。
#[allow(dead_code)]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub risk: String,
}

#[allow(dead_code)]
pub struct Registry {
    tools: HashMap<String, Tool>,
}

#[allow(dead_code)]
impl Registry {
    pub fn empty() -> Self {
        Registry {
            tools: HashMap::new(),
        }
    }

    pub fn register(&mut self, tool: Tool) {
        self.tools.insert(tool.name.clone(), tool);
    }

    #[allow(dead_code)]
    pub fn get(&self, name: &str) -> Option<&Tool> {
        self.tools.get(name)
    }

    #[allow(dead_code)]
    pub fn list(&self) -> Vec<&Tool> {
        self.tools.values().collect()
    }
}
