import type { PageControllerConfig } from './controller/PageController'

/** 浏览器插件配置 */
export interface BrowserPluginConfig extends Omit<PageControllerConfig, 'enableMask'> {
	/** 运行期间显示遮罩与指针动画，默认 false */
	enableMask?: boolean
	/** 注册浏览器工具，默认 true；关闭后只提供提示词与页面上下文 */
	enableTools?: boolean
	/** 开放实验性 execute_javascript 工具，默认 false */
	enableExecuteJavascript?: boolean
	/** 在简化页面内容进入模型上下文前做脱敏或改写 */
	transformPageContent?: (content: string) => string | Promise<string>
}
